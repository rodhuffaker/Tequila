use std::any::Any;

use crate::object::{KernelObject, ObjectType};

/// The running process, as an object a handle can refer to. Only its
/// identity exists so far; waiting on it and querying it come with
/// threads.
pub struct Process {
    id: u32,
}

impl Process {
    pub fn new(id: u32) -> Self {
        Self { id }
    }

    pub fn id(&self) -> u32 {
        self.id
    }
}

impl KernelObject for Process {
    fn object_type(&self) -> ObjectType {
        ObjectType::Process
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// A thread of the process, likewise identity only for now.
pub struct Thread {
    id: u32,
}

impl Thread {
    pub fn new(id: u32) -> Self {
        Self { id }
    }

    pub fn id(&self) -> u32 {
        self.id
    }
}

impl KernelObject for Thread {
    fn object_type(&self) -> ObjectType {
        ObjectType::Thread
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}
