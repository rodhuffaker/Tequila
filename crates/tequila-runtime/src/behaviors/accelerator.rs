//! Accelerator tables and synchronous command translation.
use super::{
    resource,
    state::ProcessState,
    window::{fail, read_bytes, send_notice, u32_at, u64_at},
};
use crate::{evidence::Evidence, registry::Registry};
use std::{collections::HashMap, sync::Arc};
use tequila_host::Host;
pub const ACCELERATOR_CREATE: &str = "ACCELERATOR.CREATE";
pub const ACCELERATOR_COPY: &str = "ACCELERATOR.COPY";
pub const ACCELERATOR_DESTROY: &str = "ACCELERATOR.DESTROY";
pub const ACCELERATOR_TRANSLATE: &str = "ACCELERATOR.TRANSLATE";
pub const ACCELERATOR_LOAD: &str = "ACCELERATOR.LOAD";
#[derive(Clone, Debug, PartialEq, Eq)]
struct Entry {
    flags: u8,
    key: u16,
    command: u16,
}
#[derive(Default)]
pub(super) struct Tables {
    next: u64,
    tables: HashMap<u64, Vec<Entry>>,
    loaded: HashMap<(u64, u32), (u64, u32)>,
}
impl Tables {
    fn insert(&mut self, entries: Vec<Entry>) -> u64 {
        self.next += 1;
        let h = 0x0500_0000 + self.next;
        self.tables.insert(h, entries);
        h
    }
}
fn decode(bytes: &[u8], resource: bool) -> Result<Vec<Entry>, u32> {
    let stride = if resource { 8 } else { 6 };
    if bytes.is_empty() || bytes.len() % stride != 0 || bytes.len() / stride > 32767 {
        return Err(1812);
    }
    let mut entries = Vec::new();
    for b in bytes.chunks_exact(stride) {
        if b[0] & !(0x1f | if resource { 0x80 } else { 0 }) != 0 || (resource && b[1] != 0) {
            return Err(87);
        }
        entries.push(Entry {
            flags: b[0] & 0x1f,
            key: u16::from_le_bytes([b[2], b[3]]),
            command: u16::from_le_bytes([b[4], b[5]]),
        });
        if resource && b[0] & 0x80 != 0 {
            return Ok(entries);
        }
    }
    if resource {
        Err(1812)
    } else {
        Ok(entries)
    }
}
fn matches(e: &Entry, message: u32, key: u64, modifiers: u8) -> bool {
    u64::from(e.key) == key
        && if e.flags & 1 != 0 {
            matches!(message, 0x100 | 0x104) && e.flags & 0x1c == modifiers
        } else {
            matches!(message, 0x102 | 0x106) && e.flags & 0x10 == modifiers & 0x10
        }
}
// Locate a command and the popup chain containing it, without holding any
// state lock across the window procedure's reentrant initialization callbacks.
fn menu_path(menus: &tequila_window::Menus, root: u64, command: u32) -> Option<Vec<(u64, usize)>> {
    let mut todo = vec![(root, Vec::new())];
    while let Some((menu, path)) = todo.pop() {
        for (index, item) in menus.get(menu)?.iter().enumerate() {
            if let Some(child) = item.submenu {
                let mut next = path.clone();
                next.push((child, index));
                todo.push((child, next));
            } else if item.command == command {
                return Some(path);
            }
        }
    }
    None
}
fn dispatch<H: Host>(s: &ProcessState<'_, H>, hwnd: u64, command: u16) -> Result<bool, u64> {
    let (root, style, capture) = {
        let ws = s.windows.lock().expect("windows mutex");
        let Some(w) = ws.window(hwnd) else {
            return Ok(false);
        };
        (
            if w.menu_height() != 0 { w.id } else { 0 },
            w.style,
            ws.input.capture,
        )
    };
    if style & 0x0800_0000 != 0 || capture != 0 {
        return Ok(true);
    }
    let path = menu_path(
        &s.menus.lock().expect("menus mutex"),
        root,
        u32::from(command),
    );
    if let Some(path) = path {
        send_notice(s, hwnd, 0x116, root, 0)?;
        for &(menu, index) in &path {
            let attached = s
                .windows
                .lock()
                .expect("windows mutex")
                .window(hwnd)
                .is_some_and(|w| w.id == root);
            if !attached
                || menu_path(
                    &s.menus.lock().expect("menus mutex"),
                    root,
                    u32::from(command),
                )
                .as_ref()
                    != Some(&path)
            {
                return Ok(true);
            }
            send_notice(s, hwnd, 0x117, menu, index as u64)?;
        }
        // Callbacks may disable/delete the command, replace the menu, or destroy
        // the window. Read the current state, never the pre-callback snapshot.
        let ws = s.windows.lock().expect("windows mutex");
        let Some(w) = ws.window(hwnd) else {
            return Ok(true);
        };
        if w.id != root || w.style & (0x0800_0000 | 0x2000_0000) != 0 {
            return Ok(true);
        }
        drop(ws);
        let menus = s.menus.lock().expect("menus mutex");
        let Some(current_path) = menu_path(&menus, root, u32::from(command)) else {
            return Ok(true);
        };
        let mut parent = root;
        for (child, index) in current_path {
            if menus
                .get(parent)
                .and_then(|items| items.get(index))
                .is_none_or(|item| item.disabled != 0)
            {
                return Ok(true);
            }
            parent = child;
        }
        let Some((h, i)) = menus.locate(root, u32::from(command), false) else {
            return Ok(true);
        };
        if menus.get(h).unwrap()[i].disabled != 0 {
            return Ok(true);
        }
    }
    send_notice(s, hwnd, 0x111, 0x10000 | u64::from(command), 0)?;
    Ok(true)
}
pub(super) fn register<'h, H: Host + Sync>(
    registry: &mut Registry<'h>,
    state: &Arc<ProcessState<'h, H>>,
) {
    for function in ["CreateAcceleratorTableA", "CreateAcceleratorTableW"] {
        let s = state.clone();
        registry.register(
            ACCELERATOR_CREATE,
            Evidence::Documented,
            &["user32.dll"],
            function,
            2,
            move |call| {
                let count = call.u64(1) as i32;
                if !(1..=32767).contains(&count) {
                    return fail(&s, call, 0, 87);
                }
                let Some(bytes) = read_bytes(&s, call.u64(0), count as usize * 6) else {
                    return fail(&s, call, 0, 998);
                };
                match decode(&bytes, false) {
                    Ok(entries) => call.set_return_u64(
                        s.accelerators
                            .lock()
                            .expect("accelerators mutex")
                            .insert(entries),
                    ),
                    Err(e) => fail(&s, call, 0, e),
                }
            },
        );
    }
    for function in ["CopyAcceleratorTableA", "CopyAcceleratorTableW"] {
        let s = state.clone();
        registry.register(
            ACCELERATOR_COPY,
            Evidence::Documented,
            &["user32.dll"],
            function,
            3,
            move |call| {
                let tables = s.accelerators.lock().expect("accelerators mutex");
                let Some(entries) = tables.tables.get(&call.u64(0)) else {
                    return fail(&s, call, 0, 6);
                };
                if call.u64(1) == 0 {
                    return call.set_return_u64(entries.len() as u64);
                }
                let count = (call.u64(2) as i32).max(0) as usize;
                let mut bytes = Vec::new();
                for e in entries.iter().take(count) {
                    bytes.extend([e.flags, 0]);
                    bytes.extend(e.key.to_le_bytes());
                    bytes.extend(e.command.to_le_bytes());
                }
                if !bytes.is_empty() && s.host.write(call.u64(1) as usize, &bytes).is_err() {
                    return fail(&s, call, 0, 998);
                }
                call.set_return_u64((bytes.len() / 6) as u64);
            },
        );
    }
    let s = state.clone();
    registry.register(
        ACCELERATOR_DESTROY,
        Evidence::Documented,
        &["user32.dll"],
        "DestroyAcceleratorTable",
        1,
        move |call| {
            let mut tables = s.accelerators.lock().expect("accelerators mutex");
            let h = call.u64(0);
            if let Some(key) = tables
                .loaded
                .iter()
                .find_map(|(key, (handle, _))| (*handle == h).then_some(*key))
            {
                let entry = tables.loaded.get_mut(&key).unwrap();
                entry.1 -= 1;
                if entry.1 != 0 {
                    return call.set_return_u64(0);
                }
                tables.loaded.remove(&key);
            }
            if tables.tables.remove(&h).is_some() {
                call.set_return_u64(1);
            } else {
                fail(&s, call, 0, 6);
            }
        },
    );
    for (function, wide) in [("LoadAcceleratorsA", false), ("LoadAcceleratorsW", true)] {
        let s = state.clone();
        registry.register(
            ACCELERATOR_LOAD,
            Evidence::Documented,
            &["user32.dll"],
            function,
            2,
            move |call| {
                let Some(name) = resource::id(&s, wide, call.u64(1)) else {
                    return fail(&s, call, 0, 87);
                };
                let modules = s.modules.lock().expect("modules mutex");
                let module = if call.u64(0) == 0 {
                    modules.first()
                } else {
                    modules.iter().find(|m| m.base == call.u64(0))
                };
                let Some(module) = module else {
                    return fail(&s, call, 0, 126);
                };
                let data = match resource::find(module, &tequila_pe::ResourceId::Id(9), &name, 0) {
                    Ok(d) => d,
                    Err(e) => return fail(&s, call, 0, e),
                };
                let key = (module.base, data.data_rva);
                let mut tables = s.accelerators.lock().expect("accelerators mutex");
                if let Some((h, refs)) = tables.loaded.get_mut(&key) {
                    *refs = refs.saturating_add(1);
                    return call.set_return_u64(*h);
                }
                if data.size > 32767 * 8 {
                    return fail(&s, call, 0, 1812);
                }
                let Some(bytes) = read_bytes(
                    &s,
                    module.base + u64::from(data.data_rva),
                    data.size as usize,
                ) else {
                    return fail(&s, call, 0, 998);
                };
                match decode(&bytes, true) {
                    Ok(entries) => {
                        let h = tables.insert(entries);
                        tables.loaded.insert(key, (h, 1));
                        call.set_return_u64(h);
                    }
                    Err(e) => fail(&s, call, 0, e),
                }
            },
        );
    }
    for function in ["TranslateAcceleratorA", "TranslateAcceleratorW"] {
        let s = state.clone();
        registry.register(
            ACCELERATOR_TRANSLATE,
            Evidence::Documented,
            &["user32.dll"],
            function,
            3,
            move |call| {
                let Some(bytes) = read_bytes(&s, call.u64(2), 48) else {
                    return fail(&s, call, 0, 998);
                };
                let hwnd = call.u64(0);
                let modifiers = {
                    let ws = s.windows.lock().expect("windows mutex");
                    if !ws.is_window(hwnd) {
                        return fail(&s, call, 0, 1400);
                    }
                    u8::from(ws.input.is_down(0x10)) * 4
                        | u8::from(ws.input.is_down(0x11)) * 8
                        | u8::from(ws.input.is_down(0x12)) * 16
                };
                let command = {
                    let tables = s.accelerators.lock().expect("accelerators mutex");
                    let Some(entries) = tables.tables.get(&call.u64(1)) else {
                        return fail(&s, call, 0, 6);
                    };
                    entries
                        .iter()
                        .find(|e| matches(e, u32_at(&bytes, 8), u64_at(&bytes, 16), modifiers))
                        .map(|e| e.command)
                };
                let Some(command) = command else {
                    return call.set_return_u64(0);
                };
                match dispatch(&s, hwnd, command) {
                    Ok(result) => call.set_return_u64(u64::from(result)),
                    Err(code) => call.request_exit(code),
                }
            },
        );
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn binary_layouts_and_modifiers() {
        assert_eq!(
            decode(&[9, 0, 65, 0, 7, 0], false).unwrap(),
            vec![Entry {
                flags: 9,
                key: 65,
                command: 7
            }]
        );
        assert!(decode(&[9, 0, 65, 0, 7, 0, 0, 0], true).is_err());
        let e = decode(&[137, 0, 65, 0, 7, 0, 0, 0], true)
            .unwrap()
            .remove(0);
        assert!(matches(&e, 0x100, 65, 8));
        assert!(!matches(&e, 0x100, 65, 12));
        assert!(!matches(&e, 0x101, 65, 8));
        assert!(decode(&[1, 2, 3], true).is_err());
    }
}
