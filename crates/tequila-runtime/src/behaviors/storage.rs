//! Per-process in-memory IStorage/IStream objects. This supports the common
//! create/open/read/write/seek/commit path; data is intentionally volatile.
use super::state::ProcessState;
use crate::{evidence::Evidence, registry::Registry};
use std::collections::HashMap;
use std::sync::Arc;
use tequila_abi::ImportCall;
use tequila_host::Host;

const E_NOINTERFACE: u64 = 0x8000_4002;
const E_NOTIMPL: u64 = 0x8000_4001;
const STG_E_FILENOTFOUND: u64 = 0x8003_0002;
const STG_E_INVALIDPOINTER: u64 = 0x8003_0008;

const STORAGE_METHODS: [&str; 18] = [
    "QueryInterface",
    "AddRef",
    "Release",
    "CreateStream",
    "OpenStream",
    "CreateStorage",
    "OpenStorage",
    "CopyTo",
    "MoveElementTo",
    "Commit",
    "Revert",
    "EnumElements",
    "DestroyElement",
    "RenameElement",
    "SetElementTimes",
    "SetClass",
    "SetStateBits",
    "Stat",
];
const STREAM_METHODS: [&str; 14] = [
    "QueryInterface",
    "AddRef",
    "Release",
    "Read",
    "Write",
    "Seek",
    "SetSize",
    "CopyTo",
    "Commit",
    "Revert",
    "LockRegion",
    "UnlockRegion",
    "Stat",
    "Clone",
];

#[derive(Default)]
pub(super) struct StorageState {
    storages: HashMap<u64, HashMap<String, Vec<u8>>>,
    streams: HashMap<u64, (u64, String, u64)>, // interface -> (storage, name, cursor)
}

fn read_name<H: Host>(s: &ProcessState<'_, H>, ptr: u64) -> Option<String> {
    if ptr == 0 {
        return None;
    }
    let mut units = Vec::new();
    for i in 0..512usize {
        let mut pair = [0u8; 2];
        s.host.read(ptr as usize + i * 2, &mut pair).ok()?;
        let unit = u16::from_le_bytes(pair);
        if unit == 0 {
            break;
        }
        units.push(unit);
    }
    Some(String::from_utf16_lossy(&units).to_lowercase())
}

fn allocate_interface<H: Host>(
    s: &ProcessState<'_, H>,
    names: &[String],
    out: u64,
) -> Result<u64, u64> {
    if out == 0 {
        return Err(STG_E_INVALIDPOINTER);
    }
    let methods: Vec<u64> = names
        .iter()
        .map(|name| {
            s.symbols
                .lock()
                .expect("symbols mutex")
                .get(&("ole32.dll".to_string(), name.clone()))
                .copied()
                .unwrap_or(0)
        })
        .collect();
    if methods.contains(&0) {
        return Err(E_NOTIMPL);
    }
    let heap = s.heaps.process_heap().map_err(|_| 0x8003_0001u64)?;
    let object = s.heaps.alloc(heap, 8, true).map_err(|_| 0x8003_0001u64)?;
    let vt = s
        .heaps
        .alloc(heap, methods.len() * 8, true)
        .map_err(|_| 0x8003_0001u64)?;
    let table: Vec<u8> = methods.iter().flat_map(|p| p.to_le_bytes()).collect();
    if s.host.write(vt, &table).is_err()
        || s.host.write(object, &vt.to_le_bytes()).is_err()
        || s.host.write(out as usize, &object.to_le_bytes()).is_err()
    {
        return Err(STG_E_INVALIDPOINTER);
    }
    Ok(object as u64)
}

fn storage_method<H: Host>(s: &ProcessState<'_, H>, index: usize, c: &mut ImportCall) {
    let this = c.u64(0);
    match index {
        0 => {
            if c.u64(2) == 0
                || s.host
                    .write(c.u64(2) as usize, &0u64.to_le_bytes())
                    .is_err()
            {
                c.set_return_u64(STG_E_INVALIDPOINTER);
            } else {
                c.set_return_u64(E_NOINTERFACE);
            }
        }
        1 | 2 => c.set_return_u64(1),
        3 | 4 => {
            let Some(name) = read_name(s, c.u64(1)) else {
                return c.set_return_u64(STG_E_INVALIDPOINTER);
            };
            let mut state = s.storage.lock().expect("storage mutex");
            let Some(storage) = state.storages.get_mut(&this) else {
                return c.set_return_u64(E_NOINTERFACE);
            };
            if index == 4 && !storage.contains_key(&name) {
                return c.set_return_u64(STG_E_FILENOTFOUND);
            }
            storage.entry(name.clone()).or_default();
            drop(state);
            match allocate_interface(s, &stream_symbol_names(), c.u64(5)) {
                Ok(stream) => {
                    s.storage
                        .lock()
                        .expect("storage mutex")
                        .streams
                        .insert(stream, (this, name, 0));
                    c.set_return_u64(0)
                }
                Err(hr) => c.set_return_u64(hr),
            }
        }
        9 | 15 => c.set_return_u64(0),
        _ => c.set_return_u64(E_NOTIMPL),
    }
}

fn stream_symbol_names() -> Vec<String> {
    STREAM_METHODS
        .iter()
        .map(|m| format!("Tequila_IStream_{m}"))
        .collect()
}

fn stream_method<H: Host>(s: &ProcessState<'_, H>, index: usize, c: &mut ImportCall) {
    let this = c.u64(0);
    match index {
        0 => {
            if c.u64(2) == 0
                || s.host
                    .write(c.u64(2) as usize, &0u64.to_le_bytes())
                    .is_err()
            {
                c.set_return_u64(STG_E_INVALIDPOINTER)
            } else {
                c.set_return_u64(E_NOINTERFACE)
            }
        }
        1 | 2 => c.set_return_u64(1),
        3 | 4 => {
            let len = (c.u64(2) as usize).min(16 * 1024 * 1024);
            let ptr = c.u64(1);
            if ptr == 0 && len > 0 {
                return c.set_return_u64(STG_E_INVALIDPOINTER);
            };
            let mut st = s.storage.lock().expect("storage mutex");
            let Some((sid, name, pos)) = st.streams.get(&this).cloned() else {
                return c.set_return_u64(E_NOINTERFACE);
            };
            let Some(data) = st.storages.get_mut(&sid).and_then(|x| x.get_mut(&name)) else {
                return c.set_return_u64(STG_E_FILENOTFOUND);
            };
            let n = if index == 3 {
                let n = len.min(data.len().saturating_sub(pos as usize));
                if n > 0
                    && s.host
                        .write(ptr as usize, &data[pos as usize..pos as usize + n])
                        .is_err()
                {
                    return c.set_return_u64(STG_E_INVALIDPOINTER);
                }
                n
            } else {
                let mut b = vec![0; len];
                if len > 0 && s.host.read(ptr as usize, &mut b).is_err() {
                    return c.set_return_u64(STG_E_INVALIDPOINTER);
                }
                let end = pos as usize + len;
                if end > data.len() {
                    data.resize(end, 0)
                }
                data[pos as usize..end].copy_from_slice(&b);
                len
            };
            st.streams.get_mut(&this).unwrap().2 = pos + n as u64;
            if c.u64(3) != 0 {
                let _ = s.host.write(c.u64(3) as usize, &(n as u32).to_le_bytes());
            }
            c.set_return_u64(0)
        }
        5 => {
            let (sid, name, pos) = match s
                .storage
                .lock()
                .expect("storage mutex")
                .streams
                .get(&this)
                .cloned()
            {
                Some(x) => x,
                None => return c.set_return_u64(E_NOINTERFACE),
            };
            let size = s
                .storage
                .lock()
                .expect("storage mutex")
                .storages
                .get(&sid)
                .and_then(|x| x.get(&name))
                .map_or(0, |d| d.len()) as i128;
            let base = match c.u64(2) {
                0 => 0,
                1 => pos as i128,
                2 => size,
                _ => return c.set_return_u64(0x8003_0001),
            };
            let next = (base as i64).saturating_add(c.u64(1) as i64).max(0) as u64;
            s.storage
                .lock()
                .expect("storage mutex")
                .streams
                .get_mut(&this)
                .unwrap()
                .2 = next;
            if c.u64(3) != 0 {
                let _ = s.host.write(c.u64(3) as usize, &next.to_le_bytes());
            }
            c.set_return_u64(0)
        }
        6 => {
            let size = c.u64(1) as usize;
            let mut st = s.storage.lock().expect("storage mutex");
            if let Some((sid, name, _)) = st.streams.get(&this).cloned() {
                if let Some(d) = st.storages.get_mut(&sid).and_then(|x| x.get_mut(&name)) {
                    d.resize(size.min(64 * 1024 * 1024), 0);
                    c.set_return_u64(0)
                } else {
                    c.set_return_u64(STG_E_FILENOTFOUND)
                }
            } else {
                c.set_return_u64(E_NOINTERFACE)
            }
        }
        8 => c.set_return_u64(0),
        _ => c.set_return_u64(E_NOTIMPL),
    }
}

pub(super) fn register<'h, H: Host + Sync>(r: &mut Registry<'h>, s: &Arc<ProcessState<'h, H>>) {
    for (i, m) in STORAGE_METHODS.iter().enumerate() {
        let state = s.clone();
        let name = format!("Tequila_IStorage_{m}");
        r.register(
            "STORAGE.METHOD",
            Evidence::Inferred,
            &["ole32.dll"],
            &name,
            8,
            move |c| storage_method(&state, i, c),
        );
    }
    for (i, m) in STREAM_METHODS.iter().enumerate() {
        let state = s.clone();
        let name = format!("Tequila_IStream_{m}");
        r.register(
            "STORAGE.STREAM",
            Evidence::Inferred,
            &["ole32.dll"],
            &name,
            8,
            move |c| stream_method(&state, i, c),
        );
    }
    let state = s.clone();
    r.register(
        "STORAGE.CREATE",
        Evidence::Documented,
        &["ole32.dll"],
        "StgCreateDocfile",
        4,
        move |c| {
            let object = match allocate_interface(
                &state,
                &STORAGE_METHODS
                    .iter()
                    .map(|m| format!("Tequila_IStorage_{m}"))
                    .collect::<Vec<_>>(),
                c.u64(3),
            ) {
                Ok(p) => p,
                Err(hr) => return c.set_return_u64(hr),
            };
            state
                .storage
                .lock()
                .expect("storage mutex")
                .storages
                .insert(object, HashMap::new());
            c.set_return_u64(0);
        },
    );
}
