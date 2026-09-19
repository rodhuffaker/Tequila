use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use tequila_host::HostMemory;
use tequila_memory::{Heaps, VirtualSpace};

/// The state the built-in behaviors share: one process's address space,
/// heaps, and last-error value. Created by
/// [`builtin_registry`](crate::builtin_registry), one per registry, so
/// separate registries are separate processes.
pub(crate) struct ProcessState<'h, H: HostMemory> {
    pub(crate) host: &'h H,
    pub(crate) space: Arc<VirtualSpace<'h, H>>,
    pub(crate) heaps: Heaps<'h, H>,
    /// `GetLastError`'s value. There is one thread; per-thread values
    /// arrive with threads (TQ17).
    last_error: AtomicU32,
}

impl<'h, H: HostMemory> ProcessState<'h, H> {
    pub(crate) fn new(host: &'h H) -> Self {
        let space = Arc::new(VirtualSpace::new(host));
        Self {
            host,
            heaps: Heaps::new(host, space.clone()),
            space,
            last_error: AtomicU32::new(0),
        }
    }

    pub(crate) fn set_last_error(&self, code: u32) {
        self.last_error.store(code, Ordering::SeqCst);
    }

    pub(crate) fn last_error(&self) -> u32 {
        self.last_error.load(Ordering::SeqCst)
    }
}
