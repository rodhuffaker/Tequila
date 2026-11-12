//! Global atom-table operations used by Windows applications to name
//! process-wide resources.

use std::sync::Arc;

use tequila_host::Host;

use super::{state::ProcessState, window::read_text};
use crate::{evidence::Evidence, registry::Registry};

pub(super) fn register<'h, H: Host + Sync>(
    registry: &mut Registry<'h>,
    state: &Arc<ProcessState<'h, H>>,
) {
    for (add, find, get, wide) in [
        (
            "GlobalAddAtomW",
            "GlobalFindAtomW",
            "GlobalGetAtomNameW",
            true,
        ),
        (
            "GlobalAddAtomA",
            "GlobalFindAtomA",
            "GlobalGetAtomNameA",
            false,
        ),
    ] {
        let s = state.clone();
        registry.register(
            "ATOM.GLOBAL",
            Evidence::Documented,
            &["kernel32.dll"],
            add,
            1,
            move |call| {
                let Some(name) = read_text(&s, wide, call.u64(0)) else {
                    return call.set_return_u64(0);
                };
                let key = name.to_lowercase();
                let mut atoms = s.global_atoms.lock().expect("global atoms mutex");
                let atom = if let Some(&atom) = atoms.by_name.get(&key) {
                    if let Some((_, refs)) = atoms.by_atom.get_mut(&atom) {
                        *refs = refs.saturating_add(1);
                    }
                    atom
                } else {
                    let start = atoms.next.max(0xC000);
                    let mut candidate = start;
                    loop {
                        if !atoms.by_atom.contains_key(&candidate) {
                            break;
                        }
                        candidate = if candidate == 0xFFFF {
                            0xC000
                        } else {
                            candidate + 1
                        };
                        if candidate == start {
                            return call.set_return_u64(0);
                        }
                    }
                    atoms.next = if candidate == 0xFFFF {
                        0xC000
                    } else {
                        candidate + 1
                    };
                    atoms.by_name.insert(key, candidate);
                    atoms.by_atom.insert(candidate, (name, 1));
                    candidate
                };
                call.set_return_u64(u64::from(atom));
            },
        );

        let s = state.clone();
        registry.register(
            "ATOM.GLOBAL",
            Evidence::Documented,
            &["kernel32.dll"],
            find,
            1,
            move |call| {
                let Some(name) = read_text(&s, wide, call.u64(0)) else {
                    return call.set_return_u64(0);
                };
                let atom = s
                    .global_atoms
                    .lock()
                    .expect("global atoms mutex")
                    .by_name
                    .get(&name.to_lowercase())
                    .copied()
                    .unwrap_or(0);
                call.set_return_u64(u64::from(atom));
            },
        );

        let s = state.clone();
        registry.register(
            "ATOM.GLOBAL",
            Evidence::Documented,
            &["kernel32.dll"],
            get,
            3,
            move |call| {
                let atom = call.u64(0) as u16;
                let buffer = call.u64(1) as usize;
                let capacity = call.u64(2) as usize;
                let atoms = s.global_atoms.lock().expect("global atoms mutex");
                let Some((name, _)) = atoms.by_atom.get(&atom) else {
                    return call.set_return_u64(0);
                };
                if buffer == 0 || capacity == 0 {
                    return call.set_return_u64(0);
                }
                if wide {
                    let mut units: Vec<u16> = name.encode_utf16().take(capacity - 1).collect();
                    let length = units.len();
                    units.push(0);
                    let bytes: Vec<u8> = units.into_iter().flat_map(u16::to_le_bytes).collect();
                    if s.host.write(buffer, &bytes).is_err() {
                        return call.set_return_u64(0);
                    }
                    call.set_return_u64(length as u64);
                } else {
                    let mut bytes = name.as_bytes()[..name.len().min(capacity - 1)].to_vec();
                    let length = bytes.len();
                    bytes.push(0);
                    if s.host.write(buffer, &bytes).is_err() {
                        return call.set_return_u64(0);
                    }
                    call.set_return_u64(length as u64);
                }
            },
        );
    }

    let s = state.clone();
    registry.register(
        "ATOM.GLOBAL",
        Evidence::Documented,
        &["kernel32.dll"],
        "GlobalDeleteAtom",
        1,
        move |call| {
            let atom = call.u64(0) as u16;
            let mut atoms = s.global_atoms.lock().expect("global atoms mutex");
            if let Some((name, refs)) = atoms.by_atom.get_mut(&atom) {
                if *refs > 1 {
                    *refs -= 1;
                    return call.set_return_u64(u64::from(atom));
                }
                let name = name.clone();
                atoms.by_atom.remove(&atom);
                atoms.by_name.remove(&name.to_lowercase());
            }
            call.set_return_u64(0);
        },
    );

    for (register_name, get_name, wide) in [
        ("RegisterClipboardFormatW", "GetClipboardFormatNameW", true),
        ("RegisterClipboardFormatA", "GetClipboardFormatNameA", false),
    ] {
        let s = state.clone();
        registry.register(
            "CLIPBOARD.FORMAT.REGISTER",
            Evidence::Documented,
            &["user32.dll"],
            register_name,
            1,
            move |call| {
                let Some(name) = read_text(&s, wide, call.u64(0)) else {
                    return call.set_return_u64(0);
                };
                let key = name.to_lowercase();
                let mut formats = s.clipboard_formats.lock().expect("clipboard formats mutex");
                if let Some(format) = formats.by_name.get(&key) {
                    return call.set_return_u64(u64::from(*format));
                }
                let start = formats.next.max(0xC000);
                let mut format = start;
                loop {
                    if !formats.by_format.contains_key(&format) {
                        break;
                    }
                    format = if format == 0xFFFF { 0xC000 } else { format + 1 };
                    if format == start {
                        return call.set_return_u64(0);
                    }
                }
                formats.next = if format == 0xFFFF { 0xC000 } else { format + 1 };
                formats.by_name.insert(key, format);
                formats.by_format.insert(format, name);
                call.set_return_u64(u64::from(format));
            },
        );

        let s = state.clone();
        registry.register(
            "CLIPBOARD.FORMAT.NAME",
            Evidence::Documented,
            &["user32.dll"],
            get_name,
            3,
            move |call| {
                let format = call.u64(0) as u16;
                let buffer = call.u64(1) as usize;
                let capacity = call.u64(2) as usize;
                if buffer == 0 || capacity == 0 {
                    return call.set_return_u64(0);
                }
                let formats = s.clipboard_formats.lock().expect("clipboard formats mutex");
                let Some(name) = formats.by_format.get(&format) else {
                    return call.set_return_u64(0);
                };
                let mut bytes = super::window::encode(name, wide);
                let unit = if wide { 2 } else { 1 };
                bytes.truncate(capacity.saturating_sub(1).saturating_mul(unit));
                let length = bytes.len() / unit;
                bytes.resize(bytes.len() + unit, 0);
                if s.host.write(buffer, &bytes).is_err() {
                    return call.set_return_u64(0);
                }
                call.set_return_u64(length as u64);
            },
        );
    }

    let s = state.clone();
    registry.register(
        "CLIPBOARD.FORMAT.QUERY",
        Evidence::Documented,
        &["user32.dll"],
        "IsClipboardFormatAvailable",
        1,
        move |call| {
            let available = s
                .clipboard
                .lock()
                .expect("clipboard mutex")
                .data
                .contains_key(&(call.u64(0) as u32));
            call.set_return_u64(u64::from(available));
        },
    );

    let s = state.clone();
    registry.register(
        "CLIPBOARD.OPEN",
        Evidence::Documented,
        &["user32.dll"],
        "OpenClipboard",
        1,
        move |call| {
            let thread = crate::guest_thread::current_id();
            let mut clipboard = s.clipboard.lock().expect("clipboard mutex");
            match clipboard.open_thread {
                None => {
                    clipboard.open_thread = Some(thread);
                    clipboard.open_count = 1;
                    clipboard.open_window = call.u64(0);
                    call.set_return_u64(1);
                }
                Some(owner) if owner == thread => {
                    clipboard.open_count = clipboard.open_count.saturating_add(1);
                    call.set_return_u64(1);
                }
                Some(_) => call.set_return_u64(0),
            }
        },
    );

    let s = state.clone();
    registry.register(
        "CLIPBOARD.CLOSE",
        Evidence::Documented,
        &["user32.dll"],
        "CloseClipboard",
        0,
        move |call| {
            let thread = crate::guest_thread::current_id();
            let mut clipboard = s.clipboard.lock().expect("clipboard mutex");
            if clipboard.open_thread != Some(thread) || clipboard.open_count == 0 {
                return call.set_return_u64(0);
            }
            clipboard.open_count -= 1;
            if clipboard.open_count == 0 {
                clipboard.open_thread = None;
                clipboard.open_window = 0;
            }
            call.set_return_u64(1);
        },
    );

    let s = state.clone();
    registry.register(
        "CLIPBOARD.EMPTY",
        Evidence::Documented,
        &["user32.dll"],
        "EmptyClipboard",
        0,
        move |call| {
            let thread = crate::guest_thread::current_id();
            let mut clipboard = s.clipboard.lock().expect("clipboard mutex");
            if clipboard.open_thread != Some(thread) {
                return call.set_return_u64(0);
            }
            clipboard.data.clear();
            clipboard.owner = clipboard.open_window;
            call.set_return_u64(1);
        },
    );

    let s = state.clone();
    registry.register(
        "CLIPBOARD.DATA.GET",
        Evidence::Documented,
        &["user32.dll"],
        "GetClipboardData",
        1,
        move |call| {
            let thread = crate::guest_thread::current_id();
            let clipboard = s.clipboard.lock().expect("clipboard mutex");
            let handle = (clipboard.open_thread == Some(thread))
                .then(|| {
                    clipboard
                        .data
                        .get(&(call.u64(0) as u32))
                        .copied()
                        .unwrap_or(0)
                })
                .unwrap_or(0);
            call.set_return_u64(handle);
        },
    );

    let s = state.clone();
    registry.register(
        "CLIPBOARD.DATA.SET",
        Evidence::Documented,
        &["user32.dll"],
        "SetClipboardData",
        2,
        move |call| {
            let thread = crate::guest_thread::current_id();
            let format = call.u64(0) as u32;
            let handle = call.u64(1);
            let mut clipboard = s.clipboard.lock().expect("clipboard mutex");
            if clipboard.open_thread != Some(thread) || handle == 0 {
                return call.set_return_u64(0);
            }
            // The stored value is a guest-owned handle (e.g. GlobalAlloc). By
            // design the guest keeps ownership of its own heap, so replacing an
            // existing format here does not free the prior handle; neither does
            // EmptyClipboard. Nothing host-side needs reclaiming.
            clipboard.data.insert(format, handle);
            call.set_return_u64(handle);
        },
    );

    let s = state.clone();
    registry.register(
        "CLIPBOARD.FORMAT.ENUM",
        Evidence::Documented,
        &["user32.dll"],
        "EnumClipboardFormats",
        1,
        move |call| {
            let thread = crate::guest_thread::current_id();
            let previous = call.u64(0) as u32;
            let clipboard = s.clipboard.lock().expect("clipboard mutex");
            let next = (clipboard.open_thread == Some(thread))
                .then(|| {
                    clipboard
                        .data
                        .range((previous.saturating_add(1))..)
                        .next()
                        .map(|(&format, _)| format)
                })
                .flatten()
                .unwrap_or(0);
            call.set_return_u64(u64::from(next));
        },
    );

    let s = state.clone();
    registry.register(
        "CLIPBOARD.FORMAT.COUNT",
        Evidence::Documented,
        &["user32.dll"],
        "CountClipboardFormats",
        0,
        // Unlike Get/Set/Enum, CountClipboardFormats does not require the
        // clipboard to be open (same as IsClipboardFormatAvailable), so it is
        // not gated on the calling thread owning it.
        move |call| {
            let clipboard = s.clipboard.lock().expect("clipboard mutex");
            call.set_return_u64(clipboard.data.len() as u64);
        },
    );

    for (name, open_window) in [
        ("GetClipboardOwner", false),
        ("GetOpenClipboardWindow", true),
    ] {
        let s = state.clone();
        registry.register(
            if open_window {
                "CLIPBOARD.OPEN.WINDOW"
            } else {
                "CLIPBOARD.OWNER"
            },
            Evidence::Documented,
            &["user32.dll"],
            name,
            0,
            move |call| {
                let clipboard = s.clipboard.lock().expect("clipboard mutex");
                let hwnd = if open_window {
                    clipboard.open_window
                } else {
                    clipboard.owner
                };
                call.set_return_u64(hwnd);
            },
        );
    }
}
