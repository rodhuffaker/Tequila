use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AbiError {
    /// The call target was address zero.
    NullTarget,
    /// More arguments were supplied than [`crate::MAX_ARGS`].
    TooManyArguments { count: usize, max: usize },
    /// A guest stack top that is zero or not 16-byte aligned.
    BadStackTop(usize),
}

impl fmt::Display for AbiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AbiError::NullTarget => write!(f, "call target is null"),
            AbiError::TooManyArguments { count, max } => {
                write!(
                    f,
                    "{count} arguments exceeds the supported maximum of {max}"
                )
            }
            AbiError::BadStackTop(top) => {
                write!(f, "stack top {top:#x} is null or not 16-byte aligned")
            }
        }
    }
}

impl std::error::Error for AbiError {}
