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

    // No host or guest clipboard contents are exposed to the process yet.
    // Report that the requested format is unavailable instead of stopping
    // applications that probe the clipboard during startup.
    registry.register(
        "CLIPBOARD.FORMAT.QUERY",
        Evidence::Documented,
        &["user32.dll"],
        "IsClipboardFormatAvailable",
        1,
        |call| call.set_return_u64(0),
    );
}
