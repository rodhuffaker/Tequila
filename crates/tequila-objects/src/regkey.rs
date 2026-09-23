use std::any::Any;
use std::sync::Arc;

use tequila_registry::Key;

use crate::object::{KernelObject, ObjectType};

/// A registry key as a kernel object: real Windows keeps `Key` among its
/// own object types (visible in WinObj under `\REGISTRY`), and a `HKEY` is
/// a handle to one exactly like a file handle is to a `File` object. This
/// is a thin wrapper so the same generic `ObjectManager`/`HandleTable`
/// machinery every other object uses (reference counting, naming,
/// duplication) applies here too; the tree itself — subkeys, values,
/// case-insensitive lookup — is `tequila_registry::Key`, which knows
/// nothing about handles.
pub struct RegistryKey {
    key: Arc<Key>,
}

impl RegistryKey {
    pub fn new(key: Arc<Key>) -> Self {
        Self { key }
    }

    pub fn key(&self) -> &Arc<Key> {
        &self.key
    }
}

impl KernelObject for RegistryKey {
    fn object_type(&self) -> ObjectType {
        ObjectType::Key
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}
