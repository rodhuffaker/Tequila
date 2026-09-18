use std::fmt;

/// Host-neutral access permissions for a range of mapped memory. Windows
/// section characteristics (`IMAGE_SCN_MEM_READ` and friends) are translated
/// into this representation before reaching a [`crate::HostMemory`] backend,
/// which knows nothing about PE.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Protection {
    pub read: bool,
    pub write: bool,
    pub execute: bool,
}

impl Protection {
    pub const NONE: Protection = Protection {
        read: false,
        write: false,
        execute: false,
    };
    pub const READ: Protection = Protection {
        read: true,
        write: false,
        execute: false,
    };
    pub const READ_WRITE: Protection = Protection {
        read: true,
        write: true,
        execute: false,
    };
    pub const READ_EXECUTE: Protection = Protection {
        read: true,
        write: false,
        execute: true,
    };
    pub const READ_WRITE_EXECUTE: Protection = Protection {
        read: true,
        write: true,
        execute: true,
    };
}

impl fmt::Display for Protection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}{}{}",
            if self.read { "R" } else { "-" },
            if self.write { "W" } else { "-" },
            if self.execute { "X" } else { "-" },
        )
    }
}
