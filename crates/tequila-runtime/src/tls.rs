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

use tequila_abi::{call, call_on_stack, Arg};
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
/// Tequila limit on image TLS modules; independent of TlsAlloc slots.
pub(crate) const MAX_MODULES: usize = 1088;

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
    collect_from(images, host, 0)
}

/// As collect, assigning indices after the already published modules.
pub(crate) fn collect_from<H: HostMemory>(
    images: &[&MappedImage<'_, H>],
    host: &H,
    first_index: u32,
) -> Result<Vec<TlsModule>, RuntimeError> {
    let mut modules = Vec::new();
    for image in images.iter().copied() {
        let Some(t) = image.tls() else { continue };
        let image_start = image.base() as u64;
        let Some(image_end) = image_start.checked_add(image.size() as u64) else {
            return Err(RuntimeError::MalformedTls);
        };
        let inside = |a: u64| (image_start..image_end).contains(&a);
        let sound = t.raw_start <= t.raw_end
            && (t.raw_end - t.raw_start)
                .checked_add(u64::from(t.zero_fill))
                .is_some_and(|size| size <= MAX_TLS_BYTES)
            && inside(t.raw_start)
            && (t.raw_end == t.raw_start || inside(t.raw_end - 1))
            && inside(t.index_address)
            && t.index_address.checked_add(3).is_some_and(inside)
            && (t.callbacks_address == 0 || inside(t.callbacks_address));
        if !sound {
            return Err(RuntimeError::MalformedTls);
        }
        let index = first_index as usize + modules.len();
        if index >= MAX_MODULES {
            return Err(RuntimeError::MalformedTls);
        }
        let index = index as u32;
        host.write(t.index_address as usize, &index.to_le_bytes())
            .map_err(|_| RuntimeError::MalformedTls)?;
        let mut callbacks = Vec::new();
        if t.callbacks_address != 0 {
            let mut terminated = false;
            for i in 0..MAX_CALLBACKS {
                let Some(offset) = (i as u64).checked_mul(8) else {
                    return Err(RuntimeError::MalformedTls);
                };
                let Some(address) = t.callbacks_address.checked_add(offset) else {
                    return Err(RuntimeError::MalformedTls);
                };
                let Some(last_byte) = address.checked_add(7) else {
                    return Err(RuntimeError::MalformedTls);
                };
                if !inside(address) || !inside(last_byte) {
                    return Err(RuntimeError::MalformedTls);
                }
                let mut word = [0u8; 8];
                host.read(t.callbacks_address as usize + i * 8, &mut word)
                    .map_err(|_| RuntimeError::MalformedTls)?;
                let callback = u64::from_le_bytes(word);
                if callback == 0 {
                    terminated = true;
                    break;
                }
                let executable = callback
                    .checked_sub(image.base() as u64)
                    .is_some_and(|rva| {
                        image.sections().iter().any(|section| {
                            section.protection.execute
                                && rva >= u64::from(section.rva)
                                && rva - u64::from(section.rva) < u64::from(section.size)
                        })
                    });
                if !executable {
                    return Err(RuntimeError::MalformedTls);
                }
                callbacks.push(callback);
            }
            if !terminated {
                return Err(RuntimeError::MalformedTls);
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
pub(crate) unsafe fn call_callbacks_reserved(
    stack_top: usize,
    modules: &[TlsModule],
    reason: u64,
    reserved: u64,
) -> Result<bool, RuntimeError> {
    for module in modules {
        for &callback in &module.callbacks {
            // Safety: forwarded to the caller.
            let returned = unsafe {
                call_on_stack(
                    stack_top,
                    callback as usize,
                    &[Arg::Int(module.base), Arg::Int(reason), Arg::Int(reserved)],
                )
            }?;
            if returned.exited() {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// Calls a dynamic module's callbacks on the current guest stack, nesting
/// above LoadLibrary rather than resetting its live stack pointer.
/// Safety: collect_from checked executable callback addresses; images must
/// remain mapped and their imports bound throughout this call.
pub(crate) unsafe fn call_callbacks_nested(module: &TlsModule, reason: u64) -> Result<(), u64> {
    for &callback in &module.callbacks {
        // Safety: forwarded from this function's contract.
        match unsafe {
            call(
                callback as usize,
                &[Arg::Int(module.base), Arg::Int(reason), Arg::Int(0)],
            )
        } {
            Ok(returned) if returned.exited() => return Err(returned.as_u64()),
            Ok(_) => {}
            Err(_) => return Err(0),
        }
    }
    Ok(())
}
