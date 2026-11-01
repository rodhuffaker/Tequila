use std::any::Any;
use std::sync::Mutex;

use tequila_host::{FileError, FileKind, HostFile};

use crate::object::{KernelObject, ObjectType};

/// Where a seek is measured from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeekMethod {
    Begin,
    Current,
    End,
}

#[derive(Debug)]
pub enum SeekError {
    /// The result would be before the start of the file.
    Negative,
    /// The file is a stream (console, pipe) and has no position.
    NotSeekable,
    Host(FileError),
}

/// An open file, device or stream: a [`HostFile`] plus the position that
/// reads and writes advance.
///
/// The position belongs to the object, not to a handle, so handles made by
/// duplication share it, as they do on Windows. One lock covers each
/// operation, so a read or write and its position update are atomic.
pub struct File {
    host: Box<dyn HostFile>,
    position: Mutex<u64>,
    /// Every write goes to the end of the file.
    append: bool,
    /// The Windows-form name it was opened by, for traces.
    name: String,
}

impl File {
    pub fn new(host: Box<dyn HostFile>, append: bool, name: impl Into<String>) -> Self {
        let name = name.into();
        Self {
            host,
            position: Mutex::new(0),
            append,
            name,
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn kind(&self) -> FileKind {
        self.host.kind()
    }

    pub fn seekable(&self) -> bool {
        self.host.seekable()
    }

    pub fn position(&self) -> u64 {
        *self.position.lock().expect("file position mutex")
    }

    /// Reads at the position and advances it by what was read. Zero bytes
    /// means the end of the file (or of the stream).
    pub fn read(&self, buf: &mut [u8]) -> Result<usize, FileError> {
        let mut position = self.position.lock().expect("file position mutex");
        let n = self.host.read(*position, buf)?;
        if self.host.seekable() {
            *position += n as u64;
        }
        Ok(n)
    }

    /// Reads from an explicit offset without changing the shared file cursor.
    pub fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize, FileError> {
        self.host.read(offset, buf)
    }

    /// Reads at an explicit offset and advances the shared cursor to the end
    /// of that read as synchronous `ReadFile` does when given an OVERLAPPED
    /// offset. Holding the position lock for both steps keeps concurrent
    /// reads from racing between a separate seek and read.
    pub fn read_at_and_advance(&self, offset: u64, buf: &mut [u8]) -> Result<usize, FileError> {
        let mut position = self.position.lock().expect("file position mutex");
        *position = offset;
        let n = self.host.read(offset, buf)?;
        if self.host.seekable() {
            *position = offset.saturating_add(n as u64);
        }
        Ok(n)
    }

    /// Writes at the position (or at the end, for an append file) and
    /// advances the position past what was written.
    pub fn write(&self, data: &[u8]) -> Result<usize, FileError> {
        let mut position = self.position.lock().expect("file position mutex");
        let at = if self.append && self.host.seekable() {
            self.host.size()?
        } else {
            *position
        };
        let n = self.host.write(at, data)?;
        if self.host.seekable() {
            *position = at + n as u64;
        }
        Ok(n)
    }

    /// Writes at an explicit offset without changing the shared file cursor.
    pub fn write_at(&self, offset: u64, data: &[u8]) -> Result<usize, FileError> {
        let at = if self.append && self.host.seekable() {
            self.host.size()?
        } else {
            offset
        };
        self.host.write(at, data)
    }

    /// Moves the position and returns the new one. Seeking past the end is
    /// allowed; before the start is not.
    pub fn seek(&self, distance: i64, method: SeekMethod) -> Result<u64, SeekError> {
        if !self.host.seekable() {
            return Err(SeekError::NotSeekable);
        }
        let mut position = self.position.lock().expect("file position mutex");
        let base = match method {
            SeekMethod::Begin => 0,
            SeekMethod::Current => *position,
            SeekMethod::End => self.host.size().map_err(SeekError::Host)?,
        };
        let target = (base as i128) + i128::from(distance);
        if target < 0 {
            return Err(SeekError::Negative);
        }
        *position = u64::try_from(target).map_err(|_| SeekError::Negative)?;
        Ok(*position)
    }

    pub fn size(&self) -> Result<u64, FileError> {
        self.host.size()
    }

    /// Makes the file end at the current position, shortening or
    /// zero-extending it.
    pub fn set_end_of_file(&self) -> Result<(), FileError> {
        let position = self.position.lock().expect("file position mutex");
        self.host.set_len(*position)
    }

    pub fn flush(&self) -> Result<(), FileError> {
        self.host.sync()
    }

    pub fn lock_range(
        &self,
        offset: u64,
        length: u64,
        exclusive: bool,
        wait: bool,
    ) -> Result<(), FileError> {
        self.host.lock_range(offset, length, exclusive, wait)
    }

    pub fn unlock_range(&self, offset: u64, length: u64) -> Result<(), FileError> {
        self.host.unlock_range(offset, length)
    }
}

impl KernelObject for File {
    fn object_type(&self) -> ObjectType {
        ObjectType::File
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use tequila_host::{FileErrorKind, HostFiles, OpenMode};
    use tequila_host_linux::LinuxHost;

    use super::*;

    fn open(name: &str, append: bool) -> (File, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("tequila-fileobj-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        let _ = std::fs::remove_file(&path);
        let mode = OpenMode {
            read: true,
            write: true,
            create: true,
            ..Default::default()
        };
        let host = LinuxHost::new().open(&path, mode).unwrap();
        (File::new(host, append, name), path)
    }

    #[test]
    fn reads_and_writes_advance_a_shared_position() {
        let (f, _) = open("pos", false);
        assert_eq!(f.write(b"hello ").unwrap(), 6);
        assert_eq!(f.write(b"world").unwrap(), 5);
        assert_eq!(f.position(), 11);
        assert_eq!(f.seek(0, SeekMethod::Begin).unwrap(), 0);
        let mut buf = [0u8; 5];
        assert_eq!(f.read(&mut buf).unwrap(), 5);
        assert_eq!(&buf, b"hello");
        assert_eq!(f.position(), 5);
        assert_eq!(f.seek(1, SeekMethod::Current).unwrap(), 6);
        assert_eq!(f.read(&mut buf).unwrap(), 5);
        assert_eq!(&buf, b"world");
        assert_eq!(f.read(&mut buf).unwrap(), 0, "end of file");
        assert_eq!(f.position(), 11);
    }

    #[test]
    fn seeking_from_each_origin_and_its_limits() {
        let (f, _) = open("seek", false);
        f.write(&[7u8; 100]).unwrap();
        assert_eq!(f.seek(-10, SeekMethod::End).unwrap(), 90);
        assert_eq!(f.seek(-40, SeekMethod::Current).unwrap(), 50);
        assert_eq!(
            f.seek(1000, SeekMethod::Begin).unwrap(),
            1000,
            "past the end is fine"
        );
        assert!(matches!(
            f.seek(-1, SeekMethod::Begin),
            Err(SeekError::Negative)
        ));
        assert!(matches!(
            f.seek(-101, SeekMethod::End),
            Err(SeekError::Negative)
        ));
        assert_eq!(f.position(), 1000, "a failed seek moves nothing");
        // Writing past the end zero-fills the gap.
        f.write(b"x").unwrap();
        assert_eq!(f.size().unwrap(), 1001);
        f.seek(100, SeekMethod::Begin).unwrap();
        let mut gap = [1u8; 4];
        f.read(&mut gap).unwrap();
        assert_eq!(gap, [0; 4]);
    }

    #[test]
    fn append_files_always_write_at_the_end() {
        let (f, path) = open("append", true);
        f.write(b"one").unwrap();
        f.seek(0, SeekMethod::Begin).unwrap();
        f.write(b"two").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"onetwo");
        assert_eq!(f.position(), 6);
    }

    #[test]
    fn set_end_of_file_truncates_and_extends_at_the_position() {
        let (f, _) = open("eof", false);
        f.write(b"0123456789").unwrap();
        f.seek(4, SeekMethod::Begin).unwrap();
        f.set_end_of_file().unwrap();
        assert_eq!(f.size().unwrap(), 4);
        f.seek(9, SeekMethod::Begin).unwrap();
        f.set_end_of_file().unwrap();
        assert_eq!(f.size().unwrap(), 9);
    }

    #[test]
    fn duplicated_handles_share_one_position_because_they_share_one_object() {
        let (f, _) = open("shared", false);
        let object: Arc<File> = Arc::new(f);
        let (a, b) = (object.clone(), object);
        a.write(b"abcdef").unwrap();
        a.seek(0, SeekMethod::Begin).unwrap();
        let mut two = [0u8; 2];
        a.read(&mut two).unwrap();
        b.read(&mut two).unwrap();
        assert_eq!(
            &two, b"cd",
            "the second reader continues where the first stopped"
        );
    }

    #[test]
    fn streams_have_no_position() {
        let host = LinuxHost::new();
        let f = File::new(host.null(), false, "NUL");
        assert!(!f.seekable());
        assert!(matches!(
            f.seek(0, SeekMethod::Begin),
            Err(SeekError::NotSeekable)
        ));
        assert_eq!(f.write(b"gone").unwrap(), 4);
        assert_eq!(f.position(), 0);
        let out = File::new(host.stdio(tequila_host::Stdio::Out), false, "CONOUT$");
        assert!(matches!(
            out.seek(0, SeekMethod::End),
            Err(SeekError::NotSeekable)
        ));
        assert_eq!(out.size().unwrap_err().kind, FileErrorKind::Other);
    }
}
