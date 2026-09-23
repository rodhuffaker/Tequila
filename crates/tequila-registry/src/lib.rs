//! tequila-registry: the Windows registry namespace (Phase 9 / TQ19).
//!
//! "Expose the Windows registry namespace without recreating an enormous
//! Windows registry" (`TEQUILA_DEVELOPMENT_PLAN_v0.1.md` §13). A
//! [`Registry`] begins with nothing in it but the five predefined root
//! keys ([`Hive`]); everything else exists only because an application
//! created it (or, later, because a specific behavior needs a value to be
//! there — none do yet). There is no copied Windows registry, no
//! persistence to host storage, and no remote/network registry: a
//! `Registry` is one process's, and disappears with it.
//!
//! [`Key`] is the tree: subkeys and values, shared by every handle opened
//! on it, so a value set through one handle is visible through another
//! (Windows keys, like Windows files, are objects that handles refer to,
//! not copies). Path components are matched case-insensitively and
//! `\`-separated, as Windows spells them; an empty path names the key
//! itself, exactly as an empty `lpSubKey` does for `RegOpenKeyEx`/
//! `RegCreateKeyEx`.
//!
//! [`Value`] is Windows-neutral on purpose: it holds what a registry value
//! *is* (a string, a number, bytes, a string list), not how `RegSetValueEx`
//! encodes it on the wire (`REG_SZ` vs `REG_EXPAND_SZ`, UTF-16 vs ANSI,
//! little-endian `DWORD` bytes). That translation is the ABI adapter's job
//! (`tequila-runtime`'s `behaviors/registry.rs`), the same split
//! `tequila-fs` makes between a parsed path and the bytes a `CreateFileW`
//! call handed over.
//!
//! What is deliberately absent, and recorded in `docs/BEHAVIOR_LEDGER.md`:
//! `RegEnumKeyEx`/`RegEnumValue`, `RegQueryInfoKey`, persistence across
//! runs, `HKEY_PERFORMANCE_DATA`/`HKEY_DYN_DATA`, the 32-bit/64-bit view
//! redirection (`KEY_WOW64_*`), symbolic-link keys, and security
//! descriptors/access checks beyond the handle's own access mask.

mod key;
mod value;

pub use key::{Hive, Key, RegistryError};
pub use value::Value;

/// A fresh registry: the five predefined roots, each empty. One belongs to
/// one process; there is no sharing between registries, as there is none
/// between two Windows machines' registries.
pub struct Registry {
    classes_root: std::sync::Arc<Key>,
    current_user: std::sync::Arc<Key>,
    local_machine: std::sync::Arc<Key>,
    users: std::sync::Arc<Key>,
    current_config: std::sync::Arc<Key>,
}

impl Default for Registry {
    fn default() -> Self {
        Self::new()
    }
}

impl Registry {
    pub fn new() -> Self {
        Self {
            classes_root: Key::root(Hive::ClassesRoot),
            current_user: Key::root(Hive::CurrentUser),
            local_machine: Key::root(Hive::LocalMachine),
            users: Key::root(Hive::Users),
            current_config: Key::root(Hive::CurrentConfig),
        }
    }

    /// The root key of `hive`. Real Windows hands these out as fixed
    /// pseudo-handle values (`HKEY_LOCAL_MACHINE` and friends); this is
    /// the object behind whichever one the adapter recognized.
    pub fn hive(&self, hive: Hive) -> std::sync::Arc<Key> {
        match hive {
            Hive::ClassesRoot => self.classes_root.clone(),
            Hive::CurrentUser => self.current_user.clone(),
            Hive::LocalMachine => self.local_machine.clone(),
            Hive::Users => self.users.clone(),
            Hive::CurrentConfig => self.current_config.clone(),
        }
    }
}
