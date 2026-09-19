use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use super::*;
use crate::event::Event;
use crate::log::KernelEvent;
use crate::manager::{NameError, ObjectManager};
use crate::object::{KernelObject, ObjectType};
use crate::process::Process;

const ALL: u32 = 0x1F0003;

struct World {
    log: KernelLog,
    manager: Arc<ObjectManager>,
}

fn world() -> World {
    let log = KernelLog::new();
    World {
        manager: ObjectManager::new(log.clone()),
        log,
    }
}

impl World {
    fn table(&self) -> HandleTable {
        HandleTable::windows(self.log.clone())
    }

    fn event(&self) -> ObjectRef {
        self.manager
            .create(Arc::new(Event::new(self.manager.dispatcher(), true, false)))
    }
}

const PLAIN: HandleAttributes = HandleAttributes {
    inherit: false,
    protect_from_close: false,
};
const INHERIT: HandleAttributes = HandleAttributes {
    inherit: true,
    protect_from_close: false,
};

/// Counts drops, to see exactly when an object dies.
struct Tracked(Arc<AtomicUsize>);
impl KernelObject for Tracked {
    fn object_type(&self) -> ObjectType {
        ObjectType::Event
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}
impl Drop for Tracked {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

// ---- handle entries are not objects -------------------------------------

#[test]
fn two_handles_reference_one_object_and_closing_either_leaves_it_alive() {
    let w = world();
    let table = w.table();
    let drops = Arc::new(AtomicUsize::new(0));
    let a = table.insert(
        w.manager.create(Arc::new(Tracked(drops.clone()))),
        ALL,
        PLAIN,
    );
    let b = table.duplicate(a, &table, None, false, false).unwrap();
    assert_ne!(a, b);
    assert!(table
        .get(a)
        .unwrap()
        .object
        .same_object(&table.get(b).unwrap().object));
    assert_eq!(
        table.get(a).unwrap().object.reference_count(),
        3,
        "two handles + the lookup's own"
    );

    table.close(a).unwrap();
    assert_eq!(
        drops.load(Ordering::SeqCst),
        0,
        "closing a handle is not destroying the object"
    );
    assert!(table.get(b).is_ok());
    table.close(b).unwrap();
    assert_eq!(
        drops.load(Ordering::SeqCst),
        1,
        "the last reference is gone"
    );
    assert_eq!(w.manager.live_objects(), 0);
}

#[test]
fn a_kernel_reference_keeps_an_object_alive_after_every_handle_closes() {
    let w = world();
    let table = w.table();
    let drops = Arc::new(AtomicUsize::new(0));
    let object = w.manager.create(Arc::new(Tracked(drops.clone())));
    let internal = object.clone(); // e.g. a running thread's own reference
    let h = table.insert(object, ALL, PLAIN);
    table.close(h).unwrap();
    assert_eq!(drops.load(Ordering::SeqCst), 0);
    drop(internal);
    assert_eq!(drops.load(Ordering::SeqCst), 1);
}

#[test]
fn access_and_attributes_belong_to_the_handle_not_the_object() {
    let w = world();
    let table = w.table();
    let a = table.insert(w.event(), ALL, INHERIT);
    let b = table.duplicate(a, &table, Some(0x2), false, false).unwrap();

    let (ra, rb) = (table.get(a).unwrap(), table.get(b).unwrap());
    assert!(ra.object.same_object(&rb.object));
    assert_eq!((ra.access, rb.access), (ALL, 0x2));
    assert_eq!(
        (ra.attributes.inherit, rb.attributes.inherit),
        (true, false)
    );

    // Changing one handle's attributes leaves the other alone.
    table.set_attributes(a, Some(false), Some(true)).unwrap();
    assert_eq!(
        table.attributes(a).unwrap(),
        HandleAttributes {
            inherit: false,
            protect_from_close: true
        }
    );
    assert_eq!(table.attributes(b).unwrap(), PLAIN);
    // And protection blocks only that handle's close.
    assert_eq!(table.close(a), Err(HandleError::ProtectedFromClose));
    table.close(b).unwrap();
    assert!(table.get(a).is_ok(), "the protected handle still works");
    table.set_attributes(a, None, Some(false)).unwrap();
    table.close(a).unwrap();
}

// ---- stale, invalid, double close ----------------------------------------

#[test]
fn invalid_stale_and_double_closed_handles_fail_observably() {
    let w = world();
    let table = w.table();
    let h = table.insert(w.event(), ALL, PLAIN);
    for bad in [
        0,
        1,
        2,
        3,
        h + 4,
        h - 1,
        0x1000_0000,
        u64::MAX,
        u64::MAX - 1,
        u64::MAX / 2 + 8,
    ] {
        assert_eq!(
            table.close(bad).unwrap_err(),
            HandleError::Invalid,
            "{bad:#x}"
        );
        assert!(table.get(bad).is_err(), "{bad:#x}");
        assert!(table.attributes(bad).is_err());
    }
    table.close(h).unwrap();
    assert_eq!(table.close(h), Err(HandleError::Invalid), "double close");
    assert!(table.get(h).is_err(), "stale handle");

    let invalid = w
        .log
        .drain()
        .into_iter()
        .filter(|e| matches!(e, KernelEvent::HandleInvalid { .. }))
        .count();
    assert!(invalid >= 10, "invalid uses are recorded, saw {invalid}");
}

// ---- pseudo-handles ------------------------------------------------------

#[test]
fn pseudo_handles_are_recognized_by_the_encoding_and_are_never_entries() {
    let w = world();
    let table = w.table();
    for i in 0..5 {
        let h = table.insert(w.event(), ALL, PLAIN);
        assert_eq!(table.pseudo(h), None, "entry {i}");
    }
    assert_eq!(table.pseudo_value(Pseudo::CurrentProcess), u64::MAX);
    assert_eq!(table.pseudo_value(Pseudo::CurrentThread), u64::MAX - 1);
    assert_eq!(table.pseudo(u64::MAX), Some(Pseudo::CurrentProcess));
    assert_eq!(table.pseudo(u64::MAX - 1), Some(Pseudo::CurrentThread));
    assert_eq!(table.pseudo(0), None);
    // Not table entries: lookups and closes treat them as unknown, so a
    // caller must decide what each operation means for a pseudo-handle.
    for pseudo in [u64::MAX, u64::MAX - 1] {
        assert!(table.get(pseudo).is_err());
        assert_eq!(table.close(pseudo), Err(HandleError::Invalid));
        assert_eq!(
            table.duplicate(pseudo, &table, None, false, false),
            Err(HandleError::Invalid)
        );
    }
    assert_eq!(table.len(), 5);
}

// ---- process scope and cross-table duplication ----------------------------

/// Process A's 0x.. and process B's 0x.. are different numbers for one
/// object, each with its own access and attributes.
#[test]
fn tables_are_process_scoped_and_share_objects_through_the_manager() {
    let w = world();
    let (a, b) = (w.table(), w.table());
    // Give A a few handles first so the values cannot coincide by luck.
    for _ in 0..3 {
        a.insert(w.event(), ALL, PLAIN);
    }
    let in_a = a.insert(w.event(), ALL, INHERIT);
    let in_b = a.duplicate(in_a, &b, Some(0x100000), false, false).unwrap();

    assert_ne!(in_a, in_b, "different processes, different handle values");
    let (ra, rb) = (a.get(in_a).unwrap(), b.get(in_b).unwrap());
    assert!(ra.object.same_object(&rb.object), "one underlying object");
    assert_eq!((ra.access, rb.access), (ALL, 0x100000));
    assert_eq!(
        (ra.attributes.inherit, rb.attributes.inherit),
        (true, false)
    );
    // Lookups hold references too; release them before counting objects.
    drop((ra, rb));

    // The value is meaningless in the other table.
    assert!(b.get(in_a).is_err());
    // Closing in one process does not touch the other's handle.
    a.close(in_a).unwrap();
    assert!(b.get(in_b).is_ok());
    assert_eq!(w.manager.live_objects(), 4);
    b.close(in_b).unwrap();
    assert_eq!(w.manager.live_objects(), 3, "now the object is gone");
}

#[test]
fn duplicate_with_close_source_moves_the_handle_even_if_protected() {
    let w = world();
    let (a, b) = (w.table(), w.table());
    let h = a.insert(w.event(), ALL, PLAIN);
    a.set_attributes(h, None, Some(true)).unwrap();
    let moved = a.duplicate(h, &b, None, false, true).unwrap();
    assert!(a.get(h).is_err(), "the source was closed");
    assert_eq!(
        b.attributes(moved).unwrap(),
        PLAIN,
        "protect-from-close is not copied"
    );
    assert_eq!(w.manager.live_objects(), 1, "the object survived the move");
}

// ---- inheritance ---------------------------------------------------------

#[test]
fn a_child_inherits_the_inheritable_handles_at_the_same_values() {
    let w = world();
    let parent = w.table();
    let h1 = parent.insert(w.event(), ALL, INHERIT); // inherited
    let h2 = parent.insert(w.event(), ALL, PLAIN); // not
    let h3 = parent.insert(w.event(), 0x2, INHERIT); // inherited, narrower access
    parent.set_attributes(h3, None, Some(true)).unwrap();

    let child = w.table();
    assert_eq!(parent.inherit_into(&child), 2);
    assert_eq!(child.len(), 2);
    assert!(child.get(h2).is_err());
    let (c1, p1) = (child.get(h1).unwrap(), parent.get(h1).unwrap());
    assert!(c1.object.same_object(&p1.object));
    assert_eq!(child.get(h3).unwrap().access, 0x2);
    assert_eq!(
        child.attributes(h3).unwrap(),
        HandleAttributes {
            inherit: true,
            protect_from_close: true
        }
    );

    // The child's table is independent: closing there leaves the parent's.
    child.set_attributes(h1, None, Some(false)).unwrap();
    child.close(h1).unwrap();
    assert!(parent.get(h1).is_ok());
    // Its free slot (h2's) is the next one it hands out.
    assert_eq!(
        child.insert(w.event(), ALL, PLAIN),
        h1,
        "lowest free slot first: h1 was just closed, so it is the most recent"
    );
}

#[test]
#[should_panic(expected = "empty table")]
fn inheritance_is_only_into_a_new_processs_empty_table() {
    let w = world();
    let (parent, child) = (w.table(), w.table());
    child.insert(w.event(), ALL, PLAIN);
    parent.inherit_into(&child);
}

// ---- the personality is separate from the table --------------------------

/// A completely different numbering: the table must not care.
struct StrangeEncoding;
impl HandleEncoding for StrangeEncoding {
    fn encode(&self, slot: usize) -> Handle {
        0x1000 + slot as u64 * 0x10 + 1
    }
    fn decode(&self, value: Handle) -> Option<usize> {
        let v = value.checked_sub(0x1000 + 1)?;
        (v % 0x10 == 0).then_some((v / 0x10) as usize)
    }
    fn pseudo(&self, value: Handle) -> Option<Pseudo> {
        (value == 7).then_some(Pseudo::CurrentProcess)
    }
    fn pseudo_value(&self, _: Pseudo) -> Handle {
        7
    }
}

#[test]
fn the_table_works_with_any_handle_encoding() {
    let w = world();
    let table = HandleTable::new(Box::new(StrangeEncoding), w.log.clone());
    let a = table.insert(w.event(), ALL, PLAIN);
    let b = table.insert(w.event(), ALL, PLAIN);
    assert_eq!((a, b), (0x1001, 0x1011));
    assert!(table.get(a).is_ok());
    assert_eq!(table.pseudo(7), Some(Pseudo::CurrentProcess));
    assert!(table.get(4).is_err() && table.get(0x1002).is_err());
    table.close(a).unwrap();
    assert_eq!(table.insert(w.event(), ALL, PLAIN), a);
}

#[test]
fn the_windows_encoding_is_nonzero_multiples_of_four_and_recycles_values() {
    let w = world();
    let table = w.table();
    let handles: Vec<_> = (0..40)
        .map(|_| table.insert(w.event(), ALL, PLAIN))
        .collect();
    assert_eq!(handles[0], 4);
    assert!(handles.iter().all(|h| *h != 0 && h % 4 == 0));
    let unique: std::collections::HashSet<_> = handles.iter().collect();
    assert_eq!(unique.len(), handles.len());

    let (a, b, c) = (handles[3], handles[9], handles[20]);
    table.close(a).unwrap();
    table.close(c).unwrap();
    table.close(b).unwrap();
    // Most recently closed first.
    assert_eq!(table.insert(w.event(), ALL, PLAIN), b);
    assert_eq!(table.insert(w.event(), ALL, PLAIN), c);
    assert_eq!(table.insert(w.event(), ALL, PLAIN), a);
    assert_eq!(
        table.insert(w.event(), ALL, PLAIN),
        4 * 41,
        "then fresh values"
    );
}

// ---- names ---------------------------------------------------------------

#[test]
fn names_are_case_sensitive_do_not_count_as_references_and_die_with_the_object() {
    let w = world();
    let table = w.table();
    let dispatcher = w.manager.dispatcher();
    let make = || Arc::new(Event::new(dispatcher.clone(), true, false)) as Arc<dyn KernelObject>;

    let (first, existed) = w
        .manager
        .create_named("Ready", ObjectType::Event, make)
        .unwrap();
    assert!(!existed);
    let h1 = table.insert(first, ALL, PLAIN);
    let (again, existed) = w
        .manager
        .create_named("Ready", ObjectType::Event, make)
        .unwrap();
    assert!(existed);
    let h2 = table.insert(again, ALL, PLAIN);
    assert!(table
        .get(h1)
        .unwrap()
        .object
        .same_object(&table.get(h2).unwrap().object));
    assert!(
        w.manager
            .open_named("ready", ObjectType::Event)
            .unwrap()
            .is_none(),
        "case sensitive"
    );
    assert_eq!(w.manager.live_objects(), 1);

    table.close(h1).unwrap();
    assert!(
        w.manager
            .open_named("Ready", ObjectType::Event)
            .unwrap()
            .is_some(),
        "h2 keeps it alive"
    );
    table.close(h2).unwrap();
    assert_eq!(w.manager.live_objects(), 0, "the name held no reference");
    assert!(w
        .manager
        .open_named("Ready", ObjectType::Event)
        .unwrap()
        .is_none());
    let (_, existed) = w
        .manager
        .create_named("Ready", ObjectType::Event, make)
        .unwrap();
    assert!(!existed, "the name is free again");
}

#[test]
fn a_name_belongs_to_one_type() {
    let w = world();
    let (_held, _) = w
        .manager
        .create_named("Shared", ObjectType::Process, {
            let d = w.manager.dispatcher();
            move || Arc::new(Process::new(7, d.clone()))
        })
        .unwrap();
    assert!(matches!(
        w.manager.open_named("Shared", ObjectType::Event),
        Err(NameError::TypeMismatch)
    ));
    assert!(matches!(
        w.manager.create_named("Shared", ObjectType::Event, {
            let d = w.manager.dispatcher();
            move || Arc::new(Event::new(d.clone(), true, false))
        }),
        Err(NameError::TypeMismatch)
    ));
    assert!(w
        .manager
        .open_named("Shared", ObjectType::Process)
        .unwrap()
        .is_some());
}

// ---- telemetry -----------------------------------------------------------

#[test]
fn every_step_of_a_handles_life_is_a_typed_event() {
    let w = world();
    let table = w.table();
    let h = table.insert(w.event(), ALL, INHERIT);
    let d = table.duplicate(h, &table, Some(0x2), false, false).unwrap();
    table.get(d).unwrap();
    table.close(h).unwrap();
    table.close(d).unwrap();
    let _ = table.close(d);

    let kinds: Vec<&str> = w
        .log
        .drain()
        .iter()
        .map(|e| match e {
            KernelEvent::ObjectCreated { .. } => "created",
            KernelEvent::HandleInserted { .. } => "inserted",
            KernelEvent::HandleDuplicated { .. } => "duplicated",
            KernelEvent::HandleUsed { .. } => "used",
            KernelEvent::HandleClosed {
                remaining_references: 1,
                ..
            } => "closed(1 left)",
            KernelEvent::HandleClosed {
                remaining_references: 0,
                ..
            } => "closed(0 left)",
            KernelEvent::ObjectDestroyed { .. } => "destroyed",
            KernelEvent::HandleInvalid { .. } => "invalid",
            other => panic!("unexpected {other:?}"),
        })
        .collect();
    // The destruction is logged by the object layer as the reference is
    // released, just before the table reports the close that caused it.
    assert_eq!(
        kinds,
        [
            "created",
            "inserted",
            "duplicated",
            "used",
            "closed(1 left)",
            "destroyed",
            "closed(0 left)",
            "invalid"
        ]
    );
    assert!(w.log.drain().is_empty(), "drain empties the log");
}

#[test]
fn the_log_is_bounded_when_nobody_drains_it() {
    let w = world();
    let table = w.table();
    for _ in 0..12_000 {
        let h = table.insert(w.event(), ALL, PLAIN);
        table.close(h).unwrap();
    }
    assert!(w.log.drain().len() <= 10_000);
}

// ---- concurrency ---------------------------------------------------------

#[test]
fn concurrent_use_of_one_table_and_manager_stays_consistent() {
    let w = world();
    let table = Arc::new(w.table());
    let manager = w.manager.clone();
    let threads: Vec<_> = (0..8)
        .map(|_| {
            let (table, manager) = (table.clone(), manager.clone());
            std::thread::spawn(move || {
                for i in 0..400 {
                    let obj =
                        manager.create(Arc::new(Event::new(manager.dispatcher(), true, false)));
                    let h = table.insert(obj, ALL, PLAIN);
                    let d = table.duplicate(h, &table, None, false, i % 2 == 0).unwrap();
                    assert!(table.get(d).is_ok());
                    if i % 2 != 0 {
                        table.close(h).unwrap();
                    }
                    table.close(d).unwrap();
                }
            })
        })
        .collect();
    for t in threads {
        t.join().unwrap();
    }
    assert!(table.is_empty());
    assert_eq!(manager.live_objects(), 0, "no reference leaked");
}
