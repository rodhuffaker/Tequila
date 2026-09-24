//! Thread-local storage for images that declare it (`__declspec(thread)`,
//! `thread_local`, and the C++ runtime's per-thread state): each module's
//! TLS directory is a template, every thread gets a copy of each, and code
//! finds its copy through `gs:[0x58]`, the TEB's `ThreadLocalStoragePointer`,
//! an array with one slot per module, indexed by the module's TLS index (a
//! `DWORD` the loader stores where the directory says).
//!
//! TLS callbacks are called with `DLL_PROCESS_ATTACH` before a module's
//! `DllMain` (or, for the executable, its entry point), `DLL_THREAD_ATTACH`
//! on a new thread, `DLL_THREAD_DETACH` as one ends, and
//! `DLL_PROCESS_DETACH` at exit.

use tequila_abi::{call_on_stack, Arg};
use tequila_host::HostMemory;
use tequila_loader::MappedImage;

use crate::error::RuntimeError;

pub(crate) const DLL_PROCESS_DETACH: u64 = 0;
pub(crate) const DLL_PROCESS_ATTACH: u64 = 1;
pub(crate) const DLL_THREAD_ATTACH: u64 = 2;
pub(crate) const DLL_THREAD_DETACH: u64 = 3;

/// The most bytes of TLS a module may ask each thread for.
const MAX_TLS_BYTES: u64 = 16 << 20;
/// The most callbacks one module may list.
const MAX_CALLBACKS: usize = 64;

/// One module's thread-local storage, made ready.
#[derive(Debug, Clone)]
pub(crate) struct TlsModule {
    /// The module's base: what its callbacks receive as `hModule`.
    pub(crate) base: u64,
    /// Its slot in each thread's array.
    pub(crate) index: u32,
    pub(crate) raw_start: u64,
    pub(crate) raw_size: usize,
    pub(crate) zero_fill: usize,
    pub(crate) callbacks: Vec<u64>,
}

impl TlsModule {
    /// How many bytes each thread's copy has.
    pub(crate) fn block_size(&self) -> usize {
        self.raw_size + self.zero_fill
    }
}

/// The TLS of every image among `images` (in load order: the executable
/// first) that has any, with indices assigned in that order and stored in
/// the images' memory. `None` entries are images without TLS and take no
/// index.
pub(crate) fn collect<H: HostMemory>(
    images: &[&MappedImage<'_, H>],
    host: &H,
) -> Result<Vec<TlsModule>, RuntimeError> {
    let mut modules = Vec::new();
    for image in images.iter().copied() {
        let Some(t) = image.tls() else { continue };
        let inside = |a: u64| {
            (image.base() as u64..(image.base() + image.size()) as u64).contains(&a)
        };
        let sound = t.raw_start <= t.raw_end
            && t.raw_end - t.raw_start + u64::from(t.zero_fill) <= MAX_TLS_BYTES
            && inside(t.raw_start)
            && (t.raw_end == t.raw_start || inside(t.raw_end - 1))
            && inside(t.index_address)
            && (t.callbacks_address == 0 || inside(t.callbacks_address));
        if !sound {
            return Err(RuntimeError::MalformedTls);
        }
        let index = modules.len() as u32;
        host.write(t.index_address as usize, &index.to_le_bytes())
            .map_err(|_| RuntimeError::MalformedTls)?;
        let mut callbacks = Vec::new();
        if t.callbacks_address != 0 {
            for i in 0..MAX_CALLBACKS {
                let mut word = [0u8; 8];
                host.read(t.callbacks_address as usize + i * 8, &mut word)
                    .map_err(|_| RuntimeError::MalformedTls)?;
                let callback = u64::from_le_bytes(word);
                if callback == 0 {
                    break;
                }
                callbacks.push(callback);
            }
        }
        modules.push(TlsModule {
            base: image.base() as u64,
            index,
            raw_start: t.raw_start,
            raw_size: (t.raw_end - t.raw_start) as usize,
            zero_fill: t.zero_fill as usize,
            callbacks,
        });
    }
    Ok(modules)
}

/// Calls the callbacks of `modules` (all of them, in order) with `reason`, on
/// the stack whose top is `stack_top`. Returns `true` if a callback ended the
/// process (`ExitProcess`), after which no more are called.
///
/// # Safety
/// The modules' code must be mapped and bound, and `stack_top` must be a
/// private stack as [`call_on_stack`] requires.
pub(crate) unsafe fn call_callbacks(
    stack_top: usize,
    modules: &[TlsModule],
    reason: u64,
) -> Result<bool, RuntimeError> {
    for module in modules {
        for &callback in &module.callbacks {
            // Safety: forwarded to the caller.
            let returned = unsafe {
                call_on_stack(
                    stack_top,
                    callback as usize,
                    &[Arg::Int(module.base), Arg::Int(reason), Arg::Int(0)],
                )
            }?;
            if returned.exited() {
                return Ok(true);
            }
        }
    }
    Ok(false)
}
