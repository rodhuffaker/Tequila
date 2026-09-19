use std::sync::Mutex;

use crate::log::{KernelEvent, KernelLog};
use crate::manager::ObjectRef;

/// A handle value as guest code sees it. How it relates to a table slot is
/// the business of a [`HandleEncoding`], not of the table.
pub type Handle = u64;

/// Handles that mean "this process" or "this thread" without being entries
/// in any table. They are recognized by the encoding, never stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pseudo {
    CurrentProcess,
    CurrentThread,
}

/// The Windows personality's handle values: which numbers a guest sees.
/// The table underneath only knows slot indices.
pub trait HandleEncoding: Send + Sync {
    fn encode(&self, slot: usize) -> Handle;
    /// The slot a value would occupy, or `None` if it cannot be an entry
    /// (zero, misaligned, a pseudo-handle, ...). Says nothing about whether
    /// that slot is in use.
    fn decode(&self, value: Handle) -> Option<usize>;
    fn pseudo(&self, value: Handle) -> Option<Pseudo>;
    /// The value guest code holds for a pseudo-handle (what
    /// `GetCurrentProcess` returns).
    fn pseudo_value(&self, pseudo: Pseudo) -> Handle;
}

/// Windows' handle values: entries are multiples of four starting at four
/// (the low bits are reserved), and `(HANDLE)-1` and `(HANDLE)-2` are the
/// current process and thread. Whether applications rely on any of this
/// beyond "opaque, nonzero" is unknown; it is reproduced because it is what
/// they can observe (INFERRED; see docs/BEHAVIOR_LEDGER.md).
pub struct WindowsEncoding;

impl HandleEncoding for WindowsEncoding {
    fn encode(&self, slot: usize) -> Handle {
        (slot as u64 + 1) * 4
    }

    fn decode(&self, value: Handle) -> Option<usize> {
        if value == 0 || !value.is_multiple_of(4) || value > u64::MAX / 2 {
            return None;
        }
        Some((value / 4 - 1) as usize)
    }

    fn pseudo(&self, value: Handle) -> Option<Pseudo> {
        match value {
            u64::MAX => Some(Pseudo::CurrentProcess),
            v if v == u64::MAX - 1 => Some(Pseudo::CurrentThread),
            _ => None,
        }
    }

    fn pseudo_value(&self, pseudo: Pseudo) -> Handle {
        match pseudo {
            Pseudo::CurrentProcess => u64::MAX,
            Pseudo::CurrentThread => u64::MAX - 1,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum HandleError {
    /// Not an open handle in this table.
    Invalid,
    /// The handle is protected from being closed.
    ProtectedFromClose,
}

/// Properties of a handle, not of its object: two handles to one object
/// can differ in these.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HandleAttributes {
    /// A child process created with handle inheritance receives this
    /// handle.
    pub inherit: bool,
    pub protect_from_close: bool,
}

/// What a lookup yields: the object, and the access *this handle* grants.
pub struct Resolved {
    pub object: ObjectRef,
    pub access: u32,
    pub attributes: HandleAttributes,
}

struct Entry {
    object: ObjectRef,
    access: u32,
    attributes: HandleAttributes,
}

#[derive(Default)]
struct Inner {
    slots: Vec<Option<Entry>>,
    /// Free slots, most recently freed last, reused first.
    free: Vec<usize>,
}

/// One process's handle table: handle entries, each a reference to an
/// object plus the access and attributes that handle carries.
pub struct HandleTable {
    encoding: Box<dyn HandleEncoding>,
    inner: Mutex<Inner>,
    log: KernelLog,
}

impl HandleTable {
    pub fn new(encoding: Box<dyn HandleEncoding>, log: KernelLog) -> Self {
        Self {
            encoding,
            inner: Mutex::new(Inner::default()),
            log,
        }
    }

    /// A table using Windows' handle values.
    pub fn windows(log: KernelLog) -> Self {
        Self::new(Box::new(WindowsEncoding), log)
    }

    /// Which pseudo-handle `value` is, if it is one. Pseudo-handles are not
    /// entries: [`HandleTable::get`] and [`HandleTable::close`] treat them as
    /// invalid, so callers decide explicitly what each operation means for
    /// them.
    pub fn pseudo(&self, value: Handle) -> Option<Pseudo> {
        self.encoding.pseudo(value)
    }

    /// The value guest code holds for `pseudo`.
    pub fn pseudo_value(&self, pseudo: Pseudo) -> Handle {
        self.encoding.pseudo_value(pseudo)
    }

    /// Adds a handle referring to `object` and returns its value. The most
    /// recently freed slot is reused first (INFERRED from how Windows
    /// recycles handle values).
    pub fn insert(&self, object: ObjectRef, access: u32, attributes: HandleAttributes) -> Handle {
        let mut inner = self.inner.lock().expect("handle table mutex");
        let (id, ty) = (object.id(), object.object_type());
        let handle = self.place(&mut inner, object, access, attributes);
        self.log.push(KernelEvent::HandleInserted {
            handle,
            object: id,
            ty,
            access,
            attributes,
        });
        handle
    }

    fn place(
        &self,
        inner: &mut Inner,
        object: ObjectRef,
        access: u32,
        attributes: HandleAttributes,
    ) -> Handle {
        let slot = inner.free.pop().unwrap_or_else(|| {
            inner.slots.push(None);
            inner.slots.len() - 1
        });
        inner.slots[slot] = Some(Entry {
            object,
            access,
            attributes,
        });
        self.encoding.encode(slot)
    }

    fn slot_of(&self, inner: &Inner, value: Handle) -> Option<usize> {
        let slot = self.encoding.decode(value)?;
        inner.slots.get(slot)?.as_ref()?;
        Some(slot)
    }

    /// The object `handle` refers to, and what the handle grants.
    pub fn get(&self, handle: Handle) -> Result<Resolved, HandleError> {
        let inner = self.inner.lock().expect("handle table mutex");
        match self.slot_of(&inner, handle) {
            Some(slot) => {
                let entry = inner.slots[slot].as_ref().expect("checked");
                self.log.push(KernelEvent::HandleUsed {
                    handle,
                    object: entry.object.id(),
                    ty: entry.object.object_type(),
                    access: entry.access,
                });
                Ok(Resolved {
                    object: entry.object.clone(),
                    access: entry.access,
                    attributes: entry.attributes,
                })
            }
            None => {
                self.log.push(KernelEvent::HandleInvalid {
                    handle,
                    operation: "lookup",
                });
                Err(HandleError::Invalid)
            }
        }
    }

    /// Closes a handle: the entry goes away and its reference to the object
    /// is dropped. The object itself dies only if that was the last
    /// reference.
    pub fn close(&self, handle: Handle) -> Result<(), HandleError> {
        let entry = {
            let mut inner = self.inner.lock().expect("handle table mutex");
            let Some(slot) = self.slot_of(&inner, handle) else {
                self.log.push(KernelEvent::HandleInvalid {
                    handle,
                    operation: "close",
                });
                return Err(HandleError::Invalid);
            };
            if inner.slots[slot]
                .as_ref()
                .expect("checked")
                .attributes
                .protect_from_close
            {
                return Err(HandleError::ProtectedFromClose);
            }
            let entry = inner.slots[slot].take().expect("checked");
            inner.free.push(slot);
            entry
        };
        // The reference is released after the table lock is dropped: an
        // object's destructor may do anything.
        let (id, ty) = (entry.object.id(), entry.object.object_type());
        let remaining = entry.object.release();
        self.log.push(KernelEvent::HandleClosed {
            handle,
            object: id,
            ty,
            remaining_references: remaining,
        });
        Ok(())
    }

    /// Makes a new handle in `destination` (which may be this table) to the
    /// object `handle` refers to here. `access` of `None` means the source
    /// handle's access. The new handle's `inherit` is as given; it never
    /// inherits the source's protect-from-close. With `close_source` the
    /// source handle is closed too, even if protected (as on Windows).
    ///
    /// Duplicating into another process's table is the same operation with
    /// a different destination: the two tables need only share an
    /// [`crate::ObjectManager`]. The new handle usually has a different
    /// value there.
    pub fn duplicate(
        &self,
        handle: Handle,
        destination: &HandleTable,
        access: Option<u32>,
        inherit: bool,
        close_source: bool,
    ) -> Result<Handle, HandleError> {
        let (object, access, closed) = {
            let mut inner = self.inner.lock().expect("handle table mutex");
            let Some(slot) = self.slot_of(&inner, handle) else {
                self.log.push(KernelEvent::HandleInvalid {
                    handle,
                    operation: "duplicate",
                });
                return Err(HandleError::Invalid);
            };
            let entry = inner.slots[slot].as_ref().expect("checked");
            let object = entry.object.clone();
            let access = access.unwrap_or(entry.access);
            let closed = close_source.then(|| {
                let entry = inner.slots[slot].take().expect("checked");
                inner.free.push(slot);
                entry
            });
            (object, access, closed)
        };

        let (id, ty) = (object.id(), object.object_type());
        let new = {
            let mut dest = destination.inner.lock().expect("handle table mutex");
            destination.place(
                &mut dest,
                object,
                access,
                HandleAttributes {
                    inherit,
                    protect_from_close: false,
                },
            )
        };
        self.log.push(KernelEvent::HandleDuplicated {
            from: handle,
            to: new,
            object: id,
            ty,
            access,
            closed_source: closed.is_some(),
        });
        drop(closed); // releases the source's reference, if it was closed
        Ok(new)
    }

    /// Gives `child` the handles of this table that are marked inheritable,
    /// at the same values, with the same access and attributes: what a child
    /// process created with handle inheritance sees. `child` must be empty.
    /// Returns how many handles were inherited.
    pub fn inherit_into(&self, child: &HandleTable) -> usize {
        let inner = self.inner.lock().expect("handle table mutex");
        let mut child_inner = child.inner.lock().expect("handle table mutex");
        assert!(
            child_inner.slots.is_empty(),
            "inheritance is into a new process's empty table"
        );
        let mut count = 0;
        for (slot, entry) in inner.slots.iter().enumerate() {
            child_inner.slots.push(match entry {
                Some(e) if e.attributes.inherit => {
                    count += 1;
                    Some(Entry {
                        object: e.object.clone(),
                        access: e.access,
                        attributes: e.attributes,
                    })
                }
                _ => None,
            });
            if child_inner.slots[slot].is_none() {
                child_inner.free.push(slot);
            }
        }
        // Free slots are reused lowest first.
        child_inner.free.reverse();
        count
    }

    pub fn attributes(&self, handle: Handle) -> Result<HandleAttributes, HandleError> {
        let inner = self.inner.lock().expect("handle table mutex");
        let slot = self.slot_of(&inner, handle).ok_or(HandleError::Invalid)?;
        Ok(inner.slots[slot].as_ref().expect("checked").attributes)
    }

    /// Changes the attributes selected by the `Some` options.
    pub fn set_attributes(
        &self,
        handle: Handle,
        inherit: Option<bool>,
        protect_from_close: Option<bool>,
    ) -> Result<(), HandleError> {
        let mut inner = self.inner.lock().expect("handle table mutex");
        let slot = self.slot_of(&inner, handle).ok_or(HandleError::Invalid)?;
        let entry = inner.slots[slot].as_mut().expect("checked");
        if let Some(v) = inherit {
            entry.attributes.inherit = v;
        }
        if let Some(v) = protect_from_close {
            entry.attributes.protect_from_close = v;
        }
        Ok(())
    }

    /// How many handles are open.
    pub fn len(&self) -> usize {
        let inner = self.inner.lock().expect("handle table mutex");
        inner.slots.iter().flatten().count()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests;
