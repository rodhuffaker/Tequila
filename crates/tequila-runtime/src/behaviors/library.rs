//! Loading libraries by name and looking up their functions (TQ59):
//! `LoadLibrary`, `FreeLibrary` and `GetProcAddress`.
//!
//! The application's own DLLs are already loaded (the loader maps what an
//! image imports), so loading one by name finds it. Windows' system DLLs are
//! not files: their module handles are made up, one per DLL that some
//! behavior implements, and a function looked up in one is the stub of the
//! behavior that implements it, the very address an import of it would have
//! had. A function nothing implements is not found.

use std::sync::Arc;

use tequila_host::Host;

use super::guest::read_ansi;
use super::state::ProcessState;
use super::win32::*;
use super::window::fail;
use super::resource::read_text_pub as read_text;
use crate::evidence::Evidence;
use crate::registry::Registry;

pub const LIBRARY_LOAD: &str = "LIBRARY.LOAD";
pub const LIBRARY_FREE: &str = "LIBRARY.FREE";
pub const LIBRARY_SYMBOL: &str = "LIBRARY.SYMBOL";

const DLLS: &[&str] = &["kernel32.dll", "kernelbase.dll"];
/// System module handles: far from any image, 64 KiB apart.
const SYSTEM_MODULE_BASE: u64 = 0x7FF0_0000_0000;
const SYSTEM_MODULE_STEP: u64 = 0x1_0000;
const ERROR_MOD_NOT_FOUND: u32 = 126;
const ERROR_PROC_NOT_FOUND: u32 = 127;

type State<'h, H> = ProcessState<'h, H>;

/// The system DLLs some behavior implements, sorted, so a handle is stable
/// for the whole run.
fn system_dlls<H: Host>(s: &State<'_, H>) -> Vec<String> {
    let symbols = s.symbols.lock().expect("symbols mutex");
    let mut dlls: Vec<String> = symbols.keys().map(|(dll, _)| dll.clone()).collect();
    dlls.sort();
    dlls.dedup();
    dlls
}

/// The handle of the system DLL `name` (lower case, with `.dll`), if any
/// behavior implements something in it.
pub(super) fn system_handle<H: Host>(s: &State<'_, H>, name: &str) -> Option<u64> {
    let index = system_dlls(s).iter().position(|d| d == name)?;
    Some(SYSTEM_MODULE_BASE + index as u64 * SYSTEM_MODULE_STEP)
}

fn system_dll_of<H: Host>(s: &State<'_, H>, handle: u64) -> Option<String> {
    let offset = handle.checked_sub(SYSTEM_MODULE_BASE)?;
    if offset % SYSTEM_MODULE_STEP != 0 {
        return None;
    }
    system_dlls(s).into_iter().nth((offset / SYSTEM_MODULE_STEP) as usize)
}

/// A file name as a module is named: the last path component, lower case,
/// with `.dll` if it has no extension.
fn module_name(path: &str) -> String {
    let file = path.rsplit(['\\', '/']).next().unwrap_or(path).to_lowercase();
    if file.contains('.') { file } else { format!("{file}.dll") }
}

pub(super) fn register<'h, H: Host + Sync>(
    registry: &mut Registry<'h>,
    state: &Arc<ProcessState<'h, H>>,
) {
    // HMODULE LoadLibraryA/W(name); LoadLibraryExA/W(name, HANDLE, flags)
    for (function, wide, extended) in [
        ("LoadLibraryA", false, false),
        ("LoadLibraryW", true, false),
        ("LoadLibraryExA", false, true),
        ("LoadLibraryExW", true, true),
    ] {
        let s = state.clone();
        registry.register(
            LIBRARY_LOAD,
            Evidence::Documented,
            DLLS,
            function,
            if extended { 3 } else { 1 },
            move |call| {
                let Some(path) = read_text(&s, wide, call.u64(0)) else {
                    return fail(&s, call, 0, ERROR_INVALID_PARAMETER);
                };
                let name = module_name(&path);
                let app = s
                    .modules
                    .lock()
                    .expect("modules mutex")
                    .iter()
                    .find(|m| m.name == name)
                    .map(|m| m.base);
                match app.or_else(|| system_handle(&s, &name)) {
                    Some(handle) => call.set_return_u64(handle),
                    None => fail(&s, call, 0, ERROR_MOD_NOT_FOUND),
                }
            },
        );
    }

    // BOOL FreeLibrary(HMODULE): every module stays loaded for the life of
    // the process; freeing one is accepted.
    let s = state.clone();
    registry.register(LIBRARY_FREE, Evidence::Inferred, DLLS, "FreeLibrary", 1, move |call| {
        let handle = call.u64(0);
        let known = system_dll_of(&s, handle).is_some()
            || s.modules.lock().expect("modules mutex").iter().any(|m| m.base == handle);
        if known {
            call.set_return_u64(1);
        } else {
            fail(&s, call, 0, ERROR_INVALID_HANDLE);
        }
    });

    // FARPROC GetProcAddress(HMODULE, LPCSTR name-or-ordinal)
    let s = state.clone();
    registry.register(LIBRARY_SYMBOL, Evidence::Documented, DLLS, "GetProcAddress", 2, move |call| {
        let (handle, name_ptr) = (call.u64(0), call.u64(1));
        // A value below 64 KiB is an ordinal, not a pointer.
        let wanted: Result<String, u32> = if name_ptr <= 0xFFFF {
            Err(name_ptr as u32)
        } else {
            match read_ansi(s.host, name_ptr as usize, 512) {
                Ok(n) => Ok(n),
                Err(_) => return fail(&s, call, 0, ERROR_INVALID_PARAMETER),
            }
        };
        let address = if let Some(dll) = system_dll_of(&s, handle) {
            // Only by name: the system's ordinals are not the ones a real
            // Windows has.
            wanted.ok().and_then(|name| {
                s.symbols.lock().expect("symbols mutex").get(&(dll, name)).copied()
            })
        } else {
            let modules = s.modules.lock().expect("modules mutex");
            modules.iter().find(|m| m.base == handle).and_then(|m| {
                let export = m.exports.iter().find(|e| match &wanted {
                    Ok(name) => e.name.as_deref() == Some(name.as_str()),
                    Err(ordinal) => e.ordinal == *ordinal,
                })?;
                // A forwarded export is not followed here.
                export.rva.filter(|_| export.forwarder.is_none()).map(|rva| m.base + u64::from(rva))
            })
        };
        match address {
            Some(a) => call.set_return_u64(a),
            None => fail(&s, call, 0, ERROR_PROC_NOT_FOUND),
        }
    });
}
