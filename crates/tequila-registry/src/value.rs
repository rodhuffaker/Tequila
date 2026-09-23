/// A registry value's data, as one of the types `RegSetValueEx`/
/// `RegQueryValueEx` define. Only the commonly used ones are modeled; the
/// adapter refuses a type this cannot hold rather than silently
/// reinterpreting it (`REG_LINK`, `REG_RESOURCE_LIST`, and the rest).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    /// `REG_SZ`: a string.
    Sz(String),
    /// `REG_EXPAND_SZ`: a string that may contain `%ENVIRONMENT%`
    /// references. Windows leaves expanding them to the reader
    /// (`ExpandEnvironmentStrings`), which is not implemented yet; this
    /// crate stores and returns the string exactly as set, unexpanded.
    ExpandSz(String),
    /// `REG_MULTI_SZ`: a sequence of strings.
    MultiSz(Vec<String>),
    /// `REG_DWORD` (and `REG_DWORD_BIG_ENDIAN`, which differs only in the
    /// byte order a caller chose to encode it with; the value itself is
    /// the same 32-bit number either way).
    Dword(u32),
    /// `REG_QWORD`.
    Qword(u64),
    /// `REG_BINARY`, and anywhere the adapter has not identified the
    /// type: opaque bytes, kept exactly as given.
    Binary(Vec<u8>),
}
