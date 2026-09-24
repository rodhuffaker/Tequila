//! Asking about windows and classes, and the small USER calls nearly every
//! GUI program makes early (TQ23): the window tree (`GetParent`,
//! `GetWindow`, `IsChild`, `EnumWindows`, `EnumChildWindows`, `FindWindow`),
//! classes (`GetClassName`, `Get`/`SetClassLongPtr`), control ids
//! (`GetDlgCtrlID`, `GetDlgItem`), system cursors and icons, and
//! `MessageBeep`.
//!
//! Z-order is creation order among children (a new child goes to the
//! bottom, which is why a dialog's tab order is the order its controls were
//! made in) and newest first among top-level windows (a new one goes on
//! top). Activation does not reorder top-level windows yet.

use std::sync::Arc;

use tequila_host::Host;
use tequila_window::ClassKey;

use super::state::ProcessState;
use super::win32::*;
use super::window::{call_guest, class_name, fail, read_text, write_truncated};
use crate::evidence::Evidence;
use crate::registry::Registry;

pub const WINDOW_TREE: &str = "WINDOW.TREE";
pub const WINDOW_ENUM: &str = "WINDOW.ENUM";
pub const WINDOW_FIND: &str = "WINDOW.FIND";
pub const WINDOW_CLASS_GET: &str = "WINDOW.CLASS.GET";
pub const WINDOW_CLASS_SET: &str = "WINDOW.CLASS.SET";
pub const WINDOW_CONTROL: &str = "WINDOW.CONTROL";
pub const RESOURCE_SYSTEM_LOAD: &str = "RESOURCE.SYSTEM.LOAD";
pub const CURSOR_SET: &str = "CURSOR.SET";
pub const SOUND_BEEP: &str = "SOUND.BEEP";

const DLLS: &[&str] = &["user32.dll"];

const ERROR_INVALID_WINDOW_HANDLE: u32 = 1400;
const ERROR_INVALID_INDEX: u32 = 1413;
const ERROR_CONTROL_ID_NOT_FOUND: u32 = 1421;
const ERROR_RESOURCE_NAME_NOT_FOUND: u32 = 1814;

const GW_HWNDFIRST: u32 = 0;
const GW_HWNDLAST: u32 = 1;
const GW_HWNDNEXT: u32 = 2;
const GW_HWNDPREV: u32 = 3;
const GW_OWNER: u32 = 4;
const GW_CHILD: u32 = 5;

const GCL_MENUNAME: i32 = -8;
const GCLP_HBRBACKGROUND: i32 = -10;
const GCLP_HCURSOR: i32 = -12;
const GCLP_HICON: i32 = -14;
const GCLP_HMODULE: i32 = -16;
const GCL_CBWNDEXTRA: i32 = -18;
const GCL_CBCLSEXTRA: i32 = -20;
const GCLP_WNDPROC: i32 = -24;
const GCL_STYLE: i32 = -26;
const GCW_ATOM: i32 = -32;
const GCLP_HICONSM: i32 = -34;

/// The system cursors (`IDC_ARROW` 32512 … `IDC_HELP` 32651) and icons
/// (`IDI_APPLICATION` 32512 … `IDI_SHIELD` 32518) `LoadCursor`/`LoadIcon`
/// return with a NULL instance, at fixed handles (Tequila-specific). The
/// host's pointer shape does not change yet.
const SYSTEM_CURSORS: std::ops::RangeInclusive<u64> = 32512..=32651;
const SYSTEM_ICONS: std::ops::RangeInclusive<u64> = 32512..=32518;
pub(super) const FIRST_CURSOR: u64 = 0x0200_0000;
pub(super) const FIRST_ICON: u64 = 0x0210_0000;

/// Which system icon (0 for `IDI_APPLICATION`, 1 `IDI_ERROR`, 2
/// `IDI_QUESTION`, 3 `IDI_WARNING`, 4 `IDI_INFORMATION`, 5 `IDI_WINLOGO`, 6
/// `IDI_SHIELD`) an icon handle is, if it is one.
pub(super) fn system_icon_index(handle: u64) -> Option<u32> {
    let offset = handle.checked_sub(FIRST_ICON)?;
    (offset % 4 == 0 && offset / 4 < 7).then_some((offset / 4) as u32)
}

/// The handle `LoadIcon(NULL, MAKEINTRESOURCE(id))` gives for a system icon
/// id (`IDI_*`, 32512 and up), if it is one.
pub(super) fn system_icon_handle(id: u64) -> Option<u64> {
    SYSTEM_ICONS
        .contains(&id)
        .then(|| FIRST_ICON + (id - SYSTEM_ICONS.start()) * 4)
}

type State<'h, H> = ProcessState<'h, H>;

/// `GetWindow`: the window in `relation` to `hwnd`, or 0.
fn related<H: Host>(state: &State<'_, H>, hwnd: u64, relation: u32) -> Result<u64, u32> {
    let ws = state.windows.lock().expect("windows mutex");
    let w = ws.window(hwnd).ok_or(ERROR_INVALID_WINDOW_HANDLE)?;
    let siblings = || {
        if w.parent == 0 {
            ws.top_levels_z()
        } else {
            ws.children(w.parent)
        }
    };
    let at = |list: Vec<u64>, step: isize| -> u64 {
        let i = list
            .iter()
            .position(|&h| h == hwnd)
            .expect("among its siblings") as isize;
        usize::try_from(i + step)
            .ok()
            .and_then(|j| list.get(j).copied())
            .unwrap_or(0)
    };
    Ok(match relation {
        GW_HWNDFIRST => siblings().first().copied().unwrap_or(0),
        GW_HWNDLAST => siblings().last().copied().unwrap_or(0),
        GW_HWNDNEXT => at(siblings(), 1),
        GW_HWNDPREV => at(siblings(), -1),
        GW_OWNER => w.owner,
        GW_CHILD => ws.children(hwnd).first().copied().unwrap_or(0),
        _ => return Err(ERROR_INVALID_PARAMETER),
    })
}

/// Calls `proc(hwnd, lparam)` for each window in `list` that still exists
/// when its turn comes, until one returns FALSE. `Ok(false)` if one did;
/// `Err` is a guest exit's code.
fn enumerate<H: Host>(
    state: &State<'_, H>,
    list: Vec<u64>,
    proc: u64,
    lparam: u64,
) -> Result<bool, u64> {
    for hwnd in list {
        if !state.windows.lock().expect("windows mutex").is_window(hwnd) {
            continue; // destroyed by an earlier callback
        }
        if call_guest(proc, &[hwnd, lparam])? as u32 == 0 {
            return Ok(false);
        }
    }
    Ok(true)
}

/// `Get`/`SetClassLong[Ptr]`: `value` `None` to read. Returns the old value,
/// or the error to fail with.
fn class_long<H: Host>(
    state: &State<'_, H>,
    hwnd: u64,
    index: i32,
    value: Option<u64>,
    pointer: bool,
) -> Result<u64, u32> {
    let mut ws = state.windows.lock().expect("windows mutex");
    let atom = ws
        .window(hwnd)
        .ok_or(ERROR_INVALID_WINDOW_HANDLE)?
        .class_atom;
    let c = ws
        .class_mut(&ClassKey::Atom(atom))
        .ok_or(ERROR_INVALID_WINDOW_HANDLE)?;
    let swap = |field: &mut u64| {
        let old = *field;
        *field = value.unwrap_or(old);
        old
    };
    let old = match index {
        i if i >= 0 => {
            let (offset, size) = (i as usize, if pointer { 8 } else { 4 });
            let bytes = c
                .extra_bytes
                .get_mut(offset..offset + size)
                .ok_or(ERROR_INVALID_INDEX)?;
            let mut old = [0u8; 8];
            old[..size].copy_from_slice(bytes);
            if let Some(v) = value {
                bytes.copy_from_slice(&v.to_le_bytes()[..size]);
            }
            u64::from_le_bytes(old)
        }
        GCLP_HBRBACKGROUND => swap(&mut c.background),
        GCLP_HCURSOR => swap(&mut c.cursor),
        GCLP_HICON => swap(&mut c.icon),
        GCLP_HICONSM => swap(&mut c.small_icon),
        GCLP_HMODULE => swap(&mut c.instance),
        GCL_MENUNAME => swap(&mut c.menu_name),
        GCLP_WNDPROC => swap(&mut c.wndproc),
        GCL_STYLE => {
            let old = c.style;
            c.style = value.map_or(old, |v| v as u32);
            u64::from(old)
        }
        GCL_CBWNDEXTRA if value.is_none() => u64::from(c.window_extra),
        GCL_CBCLSEXTRA if value.is_none() => u64::from(c.class_extra),
        GCW_ATOM if value.is_none() => u64::from(c.atom),
        _ => return Err(ERROR_INVALID_INDEX),
    };
    Ok(if pointer { old } else { old as u32 as u64 })
}

pub(super) fn register<'h, H: Host + Sync>(
    registry: &mut Registry<'h>,
    state: &Arc<ProcessState<'h, H>>,
) {
    // HWND GetParent(HWND): a child's parent, or an owned pop-up's owner
    // (documented); NULL for any other top-level window.
    let s = state.clone();
    registry.register(
        WINDOW_TREE,
        Evidence::Documented,
        DLLS,
        "GetParent",
        1,
        move |call| {
            let parent = s
                .windows
                .lock()
                .expect("windows mutex")
                .window(call.u64(0))
                .map(|w| if w.parent != 0 { w.parent } else { w.owner });
            match parent {
                Some(p) => call.set_return_u64(p),
                None => fail(&s, call, 0, ERROR_INVALID_WINDOW_HANDLE),
            }
        },
    );

    // HWND GetWindow(HWND, UINT uCmd)
    let s = state.clone();
    registry.register(
        WINDOW_TREE,
        Evidence::Documented,
        DLLS,
        "GetWindow",
        2,
        move |call| match related(&s, call.u64(0), call.u64(1) as u32) {
            Ok(h) => call.set_return_u64(h),
            Err(code) => fail(&s, call, 0, code),
        },
    );

    // BOOL IsWindowUnicode(HWND): whether the window expects UTF-16 text in
    // its messages (its class was registered, or for a system class it was
    // created, through a wide function).
    let s = state.clone();
    registry.register(
        WINDOW_TREE,
        Evidence::Documented,
        DLLS,
        "IsWindowUnicode",
        1,
        move |call| {
            let unicode = s
                .windows
                .lock()
                .expect("windows mutex")
                .window(call.u64(0))
                .map(|w| w.unicode);
            match unicode {
                Some(u) => call.set_return_u64(u64::from(u)),
                None => fail(&s, call, 0, ERROR_INVALID_WINDOW_HANDLE),
            }
        },
    );

    // BOOL IsChild(HWND hWndParent, HWND hWnd): whether hWnd is under it.
    let s = state.clone();
    registry.register(
        WINDOW_TREE,
        Evidence::Documented,
        DLLS,
        "IsChild",
        2,
        move |call| {
            let (parent, hwnd) = (call.u64(0), call.u64(1));
            let under = s
                .windows
                .lock()
                .expect("windows mutex")
                .descendants(parent)
                .contains(&hwnd);
            call.set_return_u64(u64::from(under));
        },
    );

    // BOOL EnumWindows(WNDENUMPROC, LPARAM): every top-level window, topmost
    // first. BOOL EnumChildWindows(HWND, WNDENUMPROC, LPARAM): every window
    // under one, depth first (a NULL parent: like EnumWindows). BOOL
    // EnumThreadWindows(DWORD, WNDENUMPROC, LPARAM): a thread's top-level
    // windows. Each stops when the callback returns FALSE.
    for (function, arity) in [
        ("EnumWindows", 2),
        ("EnumChildWindows", 3),
        ("EnumThreadWindows", 3),
    ] {
        let s = state.clone();
        registry.register(
            WINDOW_ENUM,
            Evidence::Documented,
            DLLS,
            function,
            arity,
            move |call| {
                let (list, proc, lparam) = {
                    let ws = s.windows.lock().expect("windows mutex");
                    match function {
                        "EnumWindows" => (ws.top_levels_z(), call.u64(0), call.u64(1)),
                        "EnumChildWindows" if call.u64(0) != 0 => {
                            (ws.descendants(call.u64(0)), call.u64(1), call.u64(2))
                        }
                        "EnumChildWindows" => (ws.top_levels_z(), call.u64(1), call.u64(2)),
                        _ => {
                            let thread = call.u64(0) as u32;
                            let mine: Vec<u64> = ws
                                .top_levels_z()
                                .into_iter()
                                .filter(|h| ws.window(*h).is_some_and(|w| w.thread == thread))
                                .collect();
                            (mine, call.u64(1), call.u64(2))
                        }
                    }
                };
                match enumerate(&s, list, proc, lparam) {
                    Ok(completed) => call.set_return_u64(u64::from(completed)),
                    Err(code) => call.request_exit(code),
                }
            },
        );
    }

    // HWND FindWindowA/W(LPCSTR lpClassName, LPCSTR lpWindowName): the
    // topmost top-level window matching both (NULL matches anything). Class
    // names match case-insensitively, as everywhere; so do window names.
    for (function, wide) in [("FindWindowA", false), ("FindWindowW", true)] {
        let s = state.clone();
        registry.register(
            WINDOW_FIND,
            Evidence::Documented,
            DLLS,
            function,
            2,
            move |call| {
                let class = class_name(&s, wide, call.u64(0));
                let title = (call.u64(1) != 0)
                    .then(|| read_text(&s, wide, call.u64(1)))
                    .flatten();
                let ws = s.windows.lock().expect("windows mutex");
                let wanted_atom = match &class {
                    Some(c) => match ws.class(&c.key()) {
                        Some(found) => Some(found.atom),
                        None => return call.set_return_u64(0),
                    },
                    None => None,
                };
                let found = ws.top_levels_z().into_iter().find(|h| {
                    let w = ws.window(*h).expect("listed");
                    wanted_atom.is_none_or(|a| w.class_atom == a)
                        && title
                            .as_ref()
                            .is_none_or(|t| w.text.eq_ignore_ascii_case(t))
                });
                call.set_return_u64(found.unwrap_or(0));
            },
        );
    }

    // int GetClassNameA/W(HWND, LPSTR, int nMaxCount)
    for (function, wide) in [("GetClassNameA", false), ("GetClassNameW", true)] {
        let s = state.clone();
        registry.register(
            WINDOW_CLASS_GET,
            Evidence::Documented,
            DLLS,
            function,
            3,
            move |call| {
                let (hwnd, buffer, max) =
                    (call.u64(0), call.u64(1), (call.u64(2) as i32).max(0) as u64);
                let name = {
                    let ws = s.windows.lock().expect("windows mutex");
                    ws.window(hwnd)
                        .and_then(|w| ws.class(&ClassKey::Atom(w.class_atom)))
                        .map(|c| c.name.clone())
                };
                let Some(name) = name else {
                    return fail(&s, call, 0, ERROR_INVALID_WINDOW_HANDLE);
                };
                match write_truncated(&s, wide, &name, buffer, max) {
                    Some(n) => call.set_return_u64(n),
                    None => fail(&s, call, 0, ERROR_NOACCESS),
                }
            },
        );
    }

    // ULONG_PTR GetClassLongPtrA/W(HWND, int), DWORD GetClassLongA/W(HWND, int),
    // and the Set forms, which return the old value.
    for (function, set, pointer) in [
        ("GetClassLongPtrA", false, true),
        ("GetClassLongPtrW", false, true),
        ("GetClassLongA", false, false),
        ("GetClassLongW", false, false),
        ("SetClassLongPtrA", true, true),
        ("SetClassLongPtrW", true, true),
        ("SetClassLongA", true, false),
        ("SetClassLongW", true, false),
    ] {
        let s = state.clone();
        let (behavior, arity) = if set {
            (WINDOW_CLASS_SET, 3)
        } else {
            (WINDOW_CLASS_GET, 2)
        };
        registry.register(
            behavior,
            Evidence::Documented,
            DLLS,
            function,
            arity,
            move |call| {
                let value = set.then(|| {
                    if pointer {
                        call.u64(2)
                    } else {
                        call.u64(2) as u32 as u64
                    }
                });
                match class_long(&s, call.u64(0), call.u64(1) as i32, value, pointer) {
                    Ok(old) => call.set_return_u64(old),
                    Err(code) => fail(&s, call, 0, code),
                }
            },
        );
    }

    // int GetDlgCtrlID(HWND): a child's id (CreateWindowEx's hMenu).
    // HWND GetDlgItem(HWND hDlg, int nIDDlgItem): the child with that id.
    let s = state.clone();
    registry.register(
        WINDOW_CONTROL,
        Evidence::Documented,
        DLLS,
        "GetDlgCtrlID",
        1,
        move |call| {
            let id = s
                .windows
                .lock()
                .expect("windows mutex")
                .window(call.u64(0))
                .map(|w| (w.id, w.parent));
            match id {
                Some((id, parent)) if parent != 0 => call.set_return_u64(id as u32 as u64),
                Some(_) => call.set_return_u64(0), // a top-level window has none
                None => fail(&s, call, 0, ERROR_INVALID_WINDOW_HANDLE),
            }
        },
    );
    let s = state.clone();
    registry.register(
        WINDOW_CONTROL,
        Evidence::Documented,
        DLLS,
        "GetDlgItem",
        2,
        move |call| {
            let (parent, id) = (call.u64(0), call.u64(1) as u32);
            let ws = s.windows.lock().expect("windows mutex");
            if !ws.is_window(parent) {
                drop(ws);
                return fail(&s, call, 0, ERROR_INVALID_WINDOW_HANDLE);
            }
            let found = ws
                .children(parent)
                .into_iter()
                .find(|h| ws.window(*h).is_some_and(|w| w.id as u32 == id));
            drop(ws);
            match found {
                Some(h) => call.set_return_u64(h),
                None => fail(&s, call, 0, ERROR_CONTROL_ID_NOT_FOUND),
            }
        },
    );

    // HCURSOR LoadCursorA/W(HINSTANCE, LPCSTR), HICON LoadIconA/W(HINSTANCE,
    // LPCSTR): the system's own (a NULL instance and an IDC_*/IDI_* id).
    // Loading an application's own cursor or icon resources is not
    // implemented yet: NULL, ERROR_RESOURCE_NAME_NOT_FOUND.
    for (function, icon) in [
        ("LoadCursorA", false),
        ("LoadCursorW", false),
        ("LoadIconA", true),
        ("LoadIconW", true),
    ] {
        let s = state.clone();
        registry.register(
            RESOURCE_SYSTEM_LOAD,
            Evidence::Documented,
            DLLS,
            function,
            2,
            move |call| {
                let (instance, name) = (call.u64(0), call.u64(1));
                let (range, first) = if icon {
                    (SYSTEM_ICONS, FIRST_ICON)
                } else {
                    (SYSTEM_CURSORS, FIRST_CURSOR)
                };
                if instance == 0 && range.contains(&name) {
                    return call.set_return_u64(first + (name - range.start()) * 4);
                }
                fail(&s, call, 0, ERROR_RESOURCE_NAME_NOT_FOUND);
            },
        );
    }

    // HCURSOR SetCursor(HCURSOR): the previous one. HCURSOR GetCursor(void).
    // Recorded, but the host's pointer shape does not follow yet.
    let s = state.clone();
    registry.register(
        CURSOR_SET,
        Evidence::Documented,
        DLLS,
        "SetCursor",
        1,
        move |call| {
            let mut cursor = s.cursor.lock().expect("cursor mutex");
            call.set_return_u64(std::mem::replace(&mut *cursor, call.u64(0)));
        },
    );
    let s = state.clone();
    registry.register(
        CURSOR_SET,
        Evidence::Documented,
        DLLS,
        "GetCursor",
        0,
        move |call| {
            call.set_return_u64(*s.cursor.lock().expect("cursor mutex"));
        },
    );

    // BOOL MessageBeep(UINT): no sound is made (Tequila-specific).
    registry.register(
        SOUND_BEEP,
        Evidence::Documented,
        DLLS,
        "MessageBeep",
        1,
        |call| call.set_return_u64(1),
    );
}
