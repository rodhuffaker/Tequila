use std::any::Any;

/// The supervisor's identity for an object: what every handle to it, in
/// any process, resolves to. Never visible to guest code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ObjectId(pub u64);

/// What kind of object something is. Named objects of different types
/// share one namespace, and asking for a name as the wrong type is an
/// error, so the type is part of an object's identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ObjectType {
    Event,
    Process,
    Thread,
    File,
    Mutex,
    Semaphore,
    Key,
}

impl ObjectType {
    pub fn as_str(self) -> &'static str {
        match self {
            ObjectType::Event => "Event",
            ObjectType::Process => "Process",
            ObjectType::Thread => "Thread",
            ObjectType::File => "File",
            ObjectType::Mutex => "Mutex",
            ObjectType::Semaphore => "Semaphore",
            ObjectType::Key => "Key",
        }
    }
}

/// Type-specific state of a kernel object. Everything generic about an
/// object (identity, lifetime, name) belongs to the [`crate::ObjectManager`];
/// what is left is what the object *is*.
pub trait KernelObject: Any + Send + Sync {
    fn object_type(&self) -> ObjectType;

    /// For recovering the concrete type: `object.as_any().downcast_ref::<Event>()`.
    fn as_any(&self) -> &dyn Any;

    /// The object as something a thread can wait on, if it is.
    fn as_waitable(&self) -> Option<&dyn crate::dispatcher::Waitable> {
        None
    }
}
