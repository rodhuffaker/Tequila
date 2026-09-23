//! tequila-objects: kernel objects and the handles that refer to them
//! (Phase 6 / TQ15).
//!
//! The model, in three layers:
//!
//! ```text
//! guest HANDLE --(HandleTable, per process)--> HandleEntry
//!                                                 |- access granted to this handle
//!                                                 |- attributes (inherit, ...)
//!                                                 '- ObjectRef --(ObjectManager)--> object
//! ```
//!
//! * The [`ObjectManager`] is the authority over objects: each has an
//!   [`ObjectId`], a type, a reference count and an optional name. An object
//!   is dropped, and its name freed, when its last [`ObjectRef`] goes away.
//! * A [`HandleTable`] belongs to one process. An entry is a handle's own
//!   record: it holds a reference to an object plus the access and
//!   attributes *that handle* has. Two handles, in one table or two, can
//!   refer to one object with different values, access and attributes.
//!   Closing a handle drops a reference; it does not itself destroy
//!   anything.
//! * A [`HandleEncoding`] is the personality: it decides which numbers guest
//!   code sees ([`WindowsEncoding`]: multiples of four) and which values
//!   are pseudo-handles. The table works in slots and never mentions those
//!   numbers. Pseudo-handles are [`Pseudo`] values the encoding recognizes;
//!   they are never table entries.
//!
//! Duplication works between tables (it needs only a shared manager), and
//! [`HandleTable::inherit_into`] is what process creation will use. Every
//! creation, duplication, use, invalid lookup, close and destruction is a
//! [`KernelEvent`] in a [`KernelLog`] for the runtime to turn into
//! telemetry.
//!
//! Nothing here knows Windows error codes or argument layouts; the adapters
//! that expose these operations decide those.

mod dispatcher;
mod event;
mod file;
mod handles;
mod log;
mod manager;
mod object;
mod process;
mod regkey;

pub use dispatcher::{
    Dispatcher, KernelMutex, NotOwner, Poll, Semaphore, TooManyPosts, WaitOutcome, Waitable,
};
pub use event::Event;
pub use file::{File, SeekError, SeekMethod};
pub use handles::{
    Handle, HandleAttributes, HandleEncoding, HandleError, HandleTable, Pseudo, Resolved,
    WindowsEncoding,
};
pub use log::{KernelEvent, KernelLog};
pub use manager::{NameError, ObjectManager, ObjectRef};
pub use object::{KernelObject, ObjectId, ObjectType};
pub use process::{Process, Thread, STILL_ACTIVE};
pub use regkey::RegistryKey;
