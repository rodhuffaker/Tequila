use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use crate::value::Value;

/// The five predefined root keys Tequila models. Real Windows has more
/// (`HKEY_PERFORMANCE_DATA`, `HKEY_DYN_DATA`, `HKEY_PERFORMANCE_TEXT`);
/// they are not implemented.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Hive {
    ClassesRoot,
    CurrentUser,
    LocalMachine,
    Users,
    CurrentConfig,
}

impl Hive {
    pub fn as_str(self) -> &'static str {
        match self {
            Hive::ClassesRoot => "HKEY_CLASSES_ROOT",
            Hive::CurrentUser => "HKEY_CURRENT_USER",
            Hive::LocalMachine => "HKEY_LOCAL_MACHINE",
            Hive::Users => "HKEY_USERS",
            Hive::CurrentConfig => "HKEY_CURRENT_CONFIG",
        }
    }
}

/// Why a key or value operation failed. The adapter turns these into the
/// Windows error codes `RegOpenKeyEx`/`RegDeleteKeyEx` document
/// (`ERROR_FILE_NOT_FOUND`, `ERROR_ACCESS_DENIED` for a key with subkeys).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegistryError {
    /// A key in the path does not exist (`RegOpenKeyEx`), or a value does
    /// not exist (`RegQueryValueEx`, `RegDeleteValue`).
    NotFound,
    /// `RegDeleteKeyEx` on a key that still has subkeys of its own.
    HasSubkeys,
}

#[derive(Default)]
struct KeyState {
    /// Keyed by lowercase name; the child itself remembers its own
    /// as-created spelling.
    subkeys: HashMap<String, Arc<Key>>,
    /// Keyed by lowercase name, so lookups are case-insensitive, as
    /// Windows value names are; the as-set spelling is kept alongside for
    /// when enumeration exists.
    values: HashMap<String, (String, Value)>,
}

/// One registry key: its own name, the values set on it, and its subkeys.
/// Shared (through `Arc`) by every handle opened on it, so a value set
/// through one handle is visible through another, as Windows keys, like
/// Windows files, are objects handles refer to rather than copies of.
pub struct Key {
    name: String,
    state: Mutex<KeyState>,
}

impl std::fmt::Debug for Key {
    /// Just the name: the full tree below it is not diagnostic detail
    /// worth printing.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Key").field("name", &self.name).finish()
    }
}

/// Splits a registry path into its non-empty, `\`-separated components.
/// An entirely empty path is zero components: it names the key itself,
/// which `RegOpenKeyEx`/`RegCreateKeyEx` allow for an empty `lpSubKey`.
fn components(path: &str) -> impl Iterator<Item = &str> {
    path.split('\\').filter(|c| !c.is_empty())
}

impl Key {
    pub(crate) fn root(hive: Hive) -> Arc<Self> {
        Arc::new(Self {
            name: hive.as_str().to_string(),
            state: Mutex::new(KeyState::default()),
        })
    }

    /// The name this key was last opened or created by (a root's hive
    /// name, otherwise the last path component). Two paths differing only
    /// in case reach one key; this is whichever spelling made it.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The value named `name` (case-insensitive), if this key has one.
    pub fn value(&self, name: &str) -> Option<Value> {
        self.state
            .lock()
            .expect("registry key mutex")
            .values
            .get(&name.to_ascii_lowercase())
            .map(|(_, v)| v.clone())
    }

    /// Sets the value named `name`, replacing it if it already exists.
    pub fn set_value(&self, name: &str, value: Value) {
        self.state
            .lock()
            .expect("registry key mutex")
            .values
            .insert(name.to_ascii_lowercase(), (name.to_string(), value));
    }

    /// Removes the value named `name`.
    pub fn delete_value(&self, name: &str) -> Result<(), RegistryError> {
        self.state
            .lock()
            .expect("registry key mutex")
            .values
            .remove(&name.to_ascii_lowercase())
            .map(|_| ())
            .ok_or(RegistryError::NotFound)
    }

    fn child(&self, name: &str) -> Option<Arc<Key>> {
        self.state
            .lock()
            .expect("registry key mutex")
            .subkeys
            .get(&name.to_ascii_lowercase())
            .cloned()
    }

    /// The subkey named `name`, creating it (empty) if it did not exist.
    /// Returns whether it already existed.
    fn child_or_create(&self, name: &str) -> (Arc<Key>, bool) {
        let mut state = self.state.lock().expect("registry key mutex");
        let lower = name.to_ascii_lowercase();
        if let Some(existing) = state.subkeys.get(&lower) {
            return (existing.clone(), true);
        }
        let created = Arc::new(Key {
            name: name.to_string(),
            state: Mutex::new(KeyState::default()),
        });
        state.subkeys.insert(lower, created.clone());
        (created, false)
    }

    fn has_subkeys(&self) -> bool {
        !self
            .state
            .lock()
            .expect("registry key mutex")
            .subkeys
            .is_empty()
    }

    fn remove_child(&self, name: &str) -> Result<(), RegistryError> {
        let mut state = self.state.lock().expect("registry key mutex");
        let lower = name.to_ascii_lowercase();
        match state.subkeys.get(&lower) {
            None => Err(RegistryError::NotFound),
            Some(child) if child.has_subkeys() => Err(RegistryError::HasSubkeys),
            Some(_) => {
                state.subkeys.remove(&lower);
                Ok(())
            }
        }
    }

    /// Opens `path` under `self` (or `self` itself, for an empty path), as
    /// `RegOpenKeyEx` does: every component named must already exist.
    pub fn open(self: &Arc<Self>, path: &str) -> Result<Arc<Key>, RegistryError> {
        let mut key = self.clone();
        for name in components(path) {
            key = key.child(name).ok_or(RegistryError::NotFound)?;
        }
        Ok(key)
    }

    /// Opens `path` under `self`, creating every missing component along
    /// the way, as `RegCreateKeyEx` documents ("creates all missing keys
    /// in the specified path"). Returns whether the final key already
    /// existed (an empty path always does: it is `self`).
    pub fn create(self: &Arc<Self>, path: &str) -> (Arc<Key>, bool) {
        let mut key = self.clone();
        let mut existed = true;
        for name in components(path) {
            let (child, was_there) = key.child_or_create(name);
            existed = was_there;
            key = child;
        }
        (key, existed)
    }

    /// Deletes the subkey `path` names, one level only, as `RegDeleteKeyEx`
    /// does: it must have no subkeys of its own (its values are deleted
    /// with it), and an empty `path` (deleting the key itself, which real
    /// `RegDeleteKeyEx` also refuses to do through the key's own handle)
    /// is `NotFound`.
    pub fn delete_subkey(self: &Arc<Self>, path: &str) -> Result<(), RegistryError> {
        let mut names: Vec<&str> = components(path).collect();
        let Some(last) = names.pop() else {
            return Err(RegistryError::NotFound);
        };
        let mut key = self.clone();
        for name in names {
            key = key.child(name).ok_or(RegistryError::NotFound)?;
        }
        key.remove_child(last)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opening_a_path_that_does_not_exist_is_not_found() {
        let root = Key::root(Hive::CurrentUser);
        assert_eq!(
            root.open("Software\\Foo").unwrap_err(),
            RegistryError::NotFound
        );
    }

    #[test]
    fn create_makes_every_missing_component_and_reports_which_already_existed() {
        let root = Key::root(Hive::CurrentUser);
        let (key, existed) = root.create("Software\\Foo\\Bar");
        assert!(!existed);
        assert_eq!(key.name(), "Bar");
        let (again, existed) = root.create("SOFTWARE\\foo\\BAR"); // case-insensitive
        assert!(existed);
        assert!(Arc::ptr_eq(&key, &again), "the same key, not a copy");
        let (_, existed) = root.create("Software");
        assert!(existed, "the intermediate component was created too");
    }

    #[test]
    fn an_empty_path_names_the_key_itself() {
        let root = Key::root(Hive::LocalMachine);
        let (child, _) = root.create("Software");
        let (same, existed) = child.create("");
        assert!(existed);
        assert!(Arc::ptr_eq(&child, &same));
        assert!(Arc::ptr_eq(&root.open("").unwrap(), &root));
    }

    #[test]
    fn values_are_shared_by_every_reference_to_one_key() {
        let root = Key::root(Hive::CurrentUser);
        let (a, _) = root.create("Software\\App");
        let b = root.open("SOFTWARE\\APP").unwrap();
        a.set_value("Version", Value::Dword(3));
        assert_eq!(b.value("version"), Some(Value::Dword(3)));
        assert_eq!(b.delete_value("VERSION"), Ok(()));
        assert_eq!(a.value("Version"), None);
        assert_eq!(a.delete_value("Version"), Err(RegistryError::NotFound));
    }

    #[test]
    fn a_key_with_subkeys_cannot_be_deleted() {
        let root = Key::root(Hive::CurrentUser);
        root.create("Software\\App\\Settings");
        assert_eq!(
            root.delete_subkey("Software\\App"),
            Err(RegistryError::HasSubkeys)
        );
        assert_eq!(root.delete_subkey("Software\\App\\Settings"), Ok(()));
        assert_eq!(root.delete_subkey("Software\\App"), Ok(()));
        assert!(root.open("Software\\App").is_err(), "gone");
    }

    #[test]
    fn deleting_a_key_also_deletes_its_own_values() {
        let root = Key::root(Hive::CurrentUser);
        let (key, _) = root.create("Software\\App");
        key.set_value("X", Value::Dword(1));
        root.delete_subkey("Software\\App").unwrap();
        assert!(root.open("Software").is_ok(), "the parent survived");
        let (again, existed) = root.create("Software\\App");
        assert!(!existed, "App had to be recreated");
        assert_eq!(again.value("X"), None, "its old values did not come back");
    }
}
