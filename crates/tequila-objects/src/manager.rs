use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use crate::dispatcher::Dispatcher;
use crate::log::{KernelEvent, KernelLog};
use crate::object::{KernelObject, ObjectId, ObjectType};

#[derive(Debug, PartialEq, Eq)]
pub enum NameError {
    /// The name belongs to an object of a different type.
    TypeMismatch,
}

struct Slot {
    object: Arc<dyn KernelObject>,
    /// How many [`ObjectRef`]s exist: handles, and kernel-internal users
    /// such as a running thread. The name does *not* count.
    refs: usize,
    name: Option<String>,
}

#[derive(Default)]
struct Inner {
    objects: HashMap<ObjectId, Slot>,
    /// Case-sensitive, as documented for Windows' named objects.
    names: HashMap<String, ObjectId>,
    next: u64,
}

/// The authority over kernel objects: it gives each an identity, counts the
/// references to it, keeps the names, and drops an object when its last
/// reference goes. Handle tables refer to objects only through
/// [`ObjectRef`]s, so tables of different processes over one manager can
/// hold different handle values for one object.
pub struct ObjectManager {
    inner: Mutex<Inner>,
    log: KernelLog,
    dispatcher: Arc<Dispatcher>,
}

impl ObjectManager {
    pub fn new(log: KernelLog) -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(Inner {
                next: 1,
                ..Inner::default()
            }),
            log,
            dispatcher: Dispatcher::new(),
        })
    }

    /// The dispatcher every waitable object of this manager uses.
    pub fn dispatcher(&self) -> Arc<Dispatcher> {
        self.dispatcher.clone()
    }

    /// Registers an unnamed object; the returned reference is the first.
    pub fn create(self: &Arc<Self>, object: Arc<dyn KernelObject>) -> ObjectRef {
        let mut inner = self.inner.lock().expect("object manager mutex");
        self.register(&mut inner, object, None)
    }

    /// Returns the live object called `name` (`existed` true), or makes one
    /// with `make` and names it. Check and insertion are one atomic step,
    /// so two creators of one name cannot both win. `Err` if the name is
    /// taken by an object of another type.
    pub fn create_named(
        self: &Arc<Self>,
        name: &str,
        ty: ObjectType,
        make: impl FnOnce() -> Arc<dyn KernelObject>,
    ) -> Result<(ObjectRef, bool), NameError> {
        let mut inner = self.inner.lock().expect("object manager mutex");
        if let Some(existing) = self.lookup_locked(&mut inner, name, ty)? {
            return Ok((existing, true));
        }
        let object = make();
        Ok((
            self.register(&mut inner, object, Some(name.to_string())),
            false,
        ))
    }

    /// The live object called `name`, if any.
    pub fn open_named(
        self: &Arc<Self>,
        name: &str,
        ty: ObjectType,
    ) -> Result<Option<ObjectRef>, NameError> {
        let mut inner = self.inner.lock().expect("object manager mutex");
        self.lookup_locked(&mut inner, name, ty)
    }

    /// How many objects are alive.
    pub fn live_objects(&self) -> usize {
        self.inner
            .lock()
            .expect("object manager mutex")
            .objects
            .len()
    }

    fn register(
        self: &Arc<Self>,
        inner: &mut Inner,
        object: Arc<dyn KernelObject>,
        name: Option<String>,
    ) -> ObjectRef {
        let id = ObjectId(inner.next);
        inner.next += 1;
        let ty = object.object_type();
        if let Some(name) = &name {
            inner.names.insert(name.clone(), id);
        }
        inner.objects.insert(
            id,
            Slot {
                object: object.clone(),
                refs: 1,
                name: name.clone(),
            },
        );
        self.log.push(KernelEvent::ObjectCreated {
            object: id,
            ty,
            name,
        });
        ObjectRef {
            manager: self.clone(),
            id,
            object,
            live: true,
        }
    }

    fn lookup_locked(
        self: &Arc<Self>,
        inner: &mut Inner,
        name: &str,
        ty: ObjectType,
    ) -> Result<Option<ObjectRef>, NameError> {
        let Some(&id) = inner.names.get(name) else {
            return Ok(None);
        };
        let slot = inner
            .objects
            .get_mut(&id)
            .expect("a name refers to a live object");
        if slot.object.object_type() != ty {
            return Err(NameError::TypeMismatch);
        }
        slot.refs += 1;
        Ok(Some(ObjectRef {
            manager: self.clone(),
            id,
            object: slot.object.clone(),
            live: true,
        }))
    }

    fn add_reference(&self, id: ObjectId) {
        let mut inner = self.inner.lock().expect("object manager mutex");
        inner
            .objects
            .get_mut(&id)
            .expect("referenced object is alive")
            .refs += 1;
    }

    /// Drops one reference; returns how many remain.
    fn release(&self, id: ObjectId) -> usize {
        let destroyed = {
            let mut inner = self.inner.lock().expect("object manager mutex");
            let slot = inner
                .objects
                .get_mut(&id)
                .expect("referenced object is alive");
            slot.refs -= 1;
            if slot.refs > 0 {
                return slot.refs;
            }
            let slot = inner.objects.remove(&id).expect("just found");
            if let Some(name) = &slot.name {
                inner.names.remove(name);
            }
            slot
        };
        // Dropped outside the lock: an object's destructor may do anything.
        self.log.push(KernelEvent::ObjectDestroyed {
            object: id,
            ty: destroyed.object.object_type(),
            name: destroyed.name.clone(),
        });
        drop(destroyed);
        0
    }

    fn references(&self, id: ObjectId) -> usize {
        let inner = self.inner.lock().expect("object manager mutex");
        inner.objects.get(&id).map_or(0, |s| s.refs)
    }
}

/// One counted reference to an object. Cloning adds a reference and
/// dropping removes one; the object dies with the last.
pub struct ObjectRef {
    manager: Arc<ObjectManager>,
    id: ObjectId,
    object: Arc<dyn KernelObject>,
    /// False once [`ObjectRef::release`] has released this reference.
    live: bool,
}

impl ObjectRef {
    pub fn id(&self) -> ObjectId {
        self.id
    }

    pub fn object(&self) -> &Arc<dyn KernelObject> {
        &self.object
    }

    pub fn object_type(&self) -> ObjectType {
        self.object.object_type()
    }

    /// How many references the object has right now (for diagnostics and
    /// tests; it can change at any moment).
    pub fn reference_count(&self) -> usize {
        self.manager.references(self.id)
    }

    /// Whether both refer to the same object.
    pub fn same_object(&self, other: &ObjectRef) -> bool {
        self.id == other.id && Arc::ptr_eq(&self.manager, &other.manager)
    }

    /// Drops this reference, returning how many remain. Used by handle
    /// tables to report a close.
    pub(crate) fn release(mut self) -> usize {
        self.live = false; // Drop must not release a second time
        self.manager.release(self.id)
    }
}

impl Clone for ObjectRef {
    fn clone(&self) -> Self {
        self.manager.add_reference(self.id);
        Self {
            manager: self.manager.clone(),
            id: self.id,
            object: self.object.clone(),
            live: true,
        }
    }
}

impl Drop for ObjectRef {
    fn drop(&mut self) {
        if self.live {
            self.manager.release(self.id);
        }
    }
}

impl std::fmt::Debug for ObjectRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "ObjectRef({:?}, {})",
            self.id,
            self.object_type().as_str()
        )
    }
}
