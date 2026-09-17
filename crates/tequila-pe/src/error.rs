use std::fmt;

/// Every failure mode the parser can report. Malformed or truncated input
/// is expected — Windows executables are untrusted foreign input — so this
/// type has no panic-shaped variants and every parse path returns `Result`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PeError {
    Truncated {
        needed: usize,
        available: usize,
        context: &'static str,
    },
    BadDosMagic(u16),
    BadPeSignature([u8; 4]),
    UnsupportedMachine(u16),
    UnsupportedOptionalHeaderMagic(u16),
    Malformed(&'static str),
}

impl fmt::Display for PeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PeError::Truncated {
                needed,
                available,
                context,
            } => write!(
                f,
                "truncated file while reading {context}: needed {needed} bytes, only {available} available"
            ),
            PeError::BadDosMagic(magic) => write!(f, "bad DOS header magic: {magic:#06x} (expected 'MZ')"),
            PeError::BadPeSignature(sig) => write!(f, "bad PE signature: {sig:02x?} (expected 'PE\\0\\0')"),
            PeError::UnsupportedMachine(machine) => write!(f, "unsupported machine type: {machine:#06x}"),
            PeError::UnsupportedOptionalHeaderMagic(magic) => write!(
                f,
                "unsupported optional header magic: {magic:#06x} (only PE32+ / 0x20b is in scope)"
            ),
            PeError::Malformed(reason) => write!(f, "malformed PE file: {reason}"),
        }
    }
}

impl std::error::Error for PeError {}
