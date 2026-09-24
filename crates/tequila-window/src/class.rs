/// A registered window class: what every window made from it starts with.
///
/// The pointer-sized fields (`icon`, `cursor`, `background`, `menu_name`,
/// `small_icon`) are kept exactly as the application gave them, for
/// `GetClassLongPtr` to hand back; nothing here draws or loads anything
/// they name.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Class {
    pub name: String,
    /// Assigned by [`crate::WindowSystem::register_class`].
    pub atom: u16,
    pub style: u32,
    pub wndproc: u64,
    pub class_extra: u32,
    pub window_extra: u32,
    pub instance: u64,
    pub icon: u64,
    pub cursor: u64,
    pub background: u64,
    pub menu_name: u64,
    pub small_icon: u64,
    /// `cbClsExtra` bytes, zeroed at registration.
    pub extra_bytes: Vec<u8>,
    /// Registered through a wide (`W`) function: its windows' procedures
    /// expect UTF-16 text in messages, not ANSI.
    pub unicode: bool,
}

/// How a class is named: by its name, matched case-insensitively, or by
/// the atom registration returned (`MAKEINTATOM`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClassKey<'a> {
    Name(&'a str),
    Atom(u16),
}

impl ClassKey<'_> {
    pub(crate) fn matches(&self, class: &Class) -> bool {
        match self {
            ClassKey::Name(name) => class.name.eq_ignore_ascii_case(name),
            ClassKey::Atom(atom) => class.atom == *atom,
        }
    }
}
