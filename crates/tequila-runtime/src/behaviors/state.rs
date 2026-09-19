use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use tequila_fs::{Namespace, WinCwd};
use tequila_host::{Host, Stdio};
use tequila_memory::{Heaps, VirtualSpace};
use tequila_objects::{
    File, HandleAttributes, HandleTable, KernelEvent, KernelLog, ObjectManager, ObjectRef, Process,
    Pseudo, Resolved, Thread,
};

use crate::registry::Telemetry;

/// The identity the process and its one thread report. Windows ids are
/// small multiples of four; these are arbitrary but fixed, so runs are
/// repeatable (INFERRED; see docs/BEHAVIOR_LEDGER.md).
pub(crate) const PROCESS_ID: u32 = 0x1234;
pub(crate) const THREAD_ID: u32 = 0x1238;

/// `PROCESS_ALL_ACCESS` / `THREAD_ALL_ACCESS` (Windows Vista and later):
/// what a pseudo-handle stands for.
const PSEUDO_ACCESS: u32 = 0x1F_FFFF;

/// `FILE_GENERIC_READ | FILE_GENERIC_WRITE`: what the standard streams grant.
const STD_ACCESS: u32 = 0x12_0089 | 0x12_0116;

/// The state the built-in behaviors share: one process's address space,
/// heaps, kernel objects, handle table and last-error value. Created by
/// [`builtin_registry`](crate::builtin_registry), one per registry, so
/// separate registries are separate processes.
pub(crate) struct ProcessState<'h, H: Host> {
    pub(crate) host: &'h H,
    pub(crate) space: Arc<VirtualSpace<'h, H>>,
    pub(crate) heaps: Heaps<'h, H>,
    pub(crate) objects: Arc<ObjectManager>,
    pub(crate) handles: HandleTable,
    /// The process and its main thread as objects. The process holds these
    /// references itself; a pseudo-handle resolves to them.
    process: ObjectRef,
    thread: ObjectRef,
    log: KernelLog,
    /// Which host directory each drive letter is.
    pub(crate) namespace: Namespace,
    /// The process's current directory, as a Windows path.
    pub(crate) cwd: Mutex<WinCwd>,
    /// `GetStdHandle`'s answers for input, output and error: the handle
    /// values guest code holds (0 when unset).
    pub(crate) std_handles: Mutex<[u64; 3]>,
    /// `GetLastError`'s value. There is one thread; per-thread values
    /// arrive with threads (TQ17).
    last_error: AtomicU32,
}

impl<'h, H: Host> ProcessState<'h, H> {
    pub(crate) fn new(host: &'h H, namespace: Namespace) -> Self {
        let space = Arc::new(VirtualSpace::new(host));
        let log = KernelLog::new();
        let objects = ObjectManager::new(log.clone());
        let process = objects.create(Arc::new(Process::new(PROCESS_ID)));
        let thread = objects.create(Arc::new(Thread::new(THREAD_ID)));
        let handles = HandleTable::windows(log.clone());

        // The standard streams are the first handles a process has, and
        // inheritable, as they are for a console program.
        let mut std_handles = [0u64; 3];
        for (slot, (which, name)) in [
            (Stdio::In, "CONIN$"),
            (Stdio::Out, "CONOUT$"),
            (Stdio::Err, "CONOUT$"),
        ]
        .into_iter()
        .enumerate()
        {
            let file = objects.create(Arc::new(File::new(host.stdio(which), false, name)));
            std_handles[slot] = handles.insert(
                file,
                STD_ACCESS,
                HandleAttributes {
                    inherit: true,
                    protect_from_close: false,
                },
            );
        }

        let cwd = WinCwd::root(namespace.first_drive().unwrap_or('C'));
        Self {
            host,
            heaps: Heaps::new(host, space.clone()),
            space,
            objects,
            handles,
            namespace,
            cwd: Mutex::new(cwd),
            std_handles: Mutex::new(std_handles),
            process,
            thread,
            log,
            last_error: AtomicU32::new(0),
        }
    }

    pub(crate) fn set_last_error(&self, code: u32) {
        self.last_error.store(code, Ordering::SeqCst);
    }

    pub(crate) fn last_error(&self) -> u32 {
        self.last_error.load(Ordering::SeqCst)
    }

    /// What a handle value refers to: a pseudo-handle stands for the
    /// process or thread itself, anything else is looked up in the table.
    /// `None` if it is neither.
    pub(crate) fn resolve(&self, value: u64) -> Option<Resolved> {
        let object = match self.handles.pseudo(value) {
            Some(Pseudo::CurrentProcess) => self.process.clone(),
            Some(Pseudo::CurrentThread) => self.thread.clone(),
            None => return self.handles.get(value).ok(),
        };
        Some(Resolved {
            object,
            access: PSEUDO_ACCESS,
            attributes: Default::default(),
        })
    }

    /// Whether `value` designates this process (its pseudo-handle, or a
    /// real handle to its process object).
    pub(crate) fn is_this_process(&self, value: u64) -> bool {
        self.resolve(value)
            .is_some_and(|r| r.object.same_object(&self.process))
    }

    pub(crate) fn process_ref(&self) -> ObjectRef {
        self.process.clone()
    }

    pub(crate) fn thread_ref(&self) -> ObjectRef {
        self.thread.clone()
    }

    /// The object-layer events since the last call, as telemetry.
    pub(crate) fn drain_telemetry(&self) -> Vec<Telemetry> {
        self.log.drain().iter().map(telemetry_of).collect()
    }
}

fn telemetry_of(event: &KernelEvent) -> Telemetry {
    use serde_json::json;
    let hex = |v: u64| format!("{v:#x}");
    let (behavior, arguments, result) = match event {
        KernelEvent::ObjectCreated { object, ty, name } => (
            "OBJECT.CREATE",
            json!({ "object": object.0, "type": ty.as_str(), "name": name }),
            json!(null),
        ),
        KernelEvent::ObjectDestroyed { object, ty, name } => (
            "OBJECT.DESTROY",
            json!({ "object": object.0, "type": ty.as_str(), "name": name }),
            json!(null),
        ),
        KernelEvent::HandleInserted {
            handle,
            object,
            ty,
            access,
            attributes,
        } => (
            "HANDLE.TABLE.INSERT",
            json!({
                "handle": hex(*handle), "object": object.0, "type": ty.as_str(),
                "access": hex(u64::from(*access)),
                "inherit": attributes.inherit, "protect_from_close": attributes.protect_from_close,
            }),
            json!(null),
        ),
        KernelEvent::HandleDuplicated {
            from,
            to,
            object,
            ty,
            access,
            closed_source,
        } => (
            "HANDLE.TABLE.DUPLICATE",
            json!({
                "from": hex(*from), "to": hex(*to), "object": object.0, "type": ty.as_str(),
                "access": hex(u64::from(*access)), "closed_source": closed_source,
            }),
            json!(null),
        ),
        KernelEvent::HandleClosed {
            handle,
            object,
            ty,
            remaining_references,
        } => (
            "HANDLE.TABLE.CLOSE",
            json!({ "handle": hex(*handle), "object": object.0, "type": ty.as_str() }),
            json!({ "remaining_references": remaining_references }),
        ),
        KernelEvent::HandleUsed {
            handle,
            object,
            ty,
            access,
        } => (
            "HANDLE.TABLE.LOOKUP",
            json!({
                "handle": hex(*handle), "object": object.0, "type": ty.as_str(),
                "access": hex(u64::from(*access)),
            }),
            json!(null),
        ),
        KernelEvent::HandleInvalid { handle, operation } => (
            "HANDLE.TABLE.INVALID",
            json!({ "handle": hex(*handle), "operation": operation }),
            json!(null),
        ),
    };
    Telemetry {
        behavior: behavior.to_string(),
        arguments,
        result,
    }
}
