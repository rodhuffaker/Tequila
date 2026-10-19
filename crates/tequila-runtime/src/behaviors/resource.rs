//! Resources are borrowed from mapped modules; no allocation or DLL emulation.
use super::{
    state::ProcessState,
    win32::ERROR_NOACCESS,
    window::{fail, read_text},
};
use crate::{
    evidence::Evidence,
    registry::{ModuleInfo, Registry},
};
use std::sync::Arc;
use tequila_host::Host;
use tequila_pe::{ResourceDataEntry, ResourceDirectory, ResourceId, ResourceNode};

pub const MODULE_GET: &str = "MODULE.GET";
pub const RESOURCE_FIND: &str = "RESOURCE.FIND";
pub const RESOURCE_STRING_LOAD: &str = "RESOURCE.STRING.LOAD";
pub const RESOURCE_LOAD: &str = "RESOURCE.LOAD";
const DLLS: &[&str] = &["kernel32.dll", "kernelbase.dll"];
/// The language Tequila's user has: US English (INFERRED; see the ledger).
const USER_LANGUAGE: u16 = 0x0409;
const PRIMARY_ENGLISH: u32 = 0x09;

pub(super) fn read_text_pub<H: Host>(
    s: &ProcessState<'_, H>,
    wide: bool,
    ptr: u64,
) -> Option<String> {
    read_text(s, wide, ptr)
}

pub(super) fn id<H: Host>(s: &ProcessState<'_, H>, wide: bool, ptr: u64) -> Option<ResourceId> {
    if ptr <= 0xffff {
        return Some(ResourceId::Id(ptr as u32));
    }
    let text = read_text(s, wide, ptr)?;
    if let Some(number) = text.strip_prefix('#') {
        return number.parse::<u16>().ok().map(|n| ResourceId::Id(n.into()));
    }
    Some(ResourceId::Name(text))
}
fn directory<'a>(tree: &'a ResourceDirectory, id: &ResourceId) -> Option<&'a ResourceDirectory> {
    tree.entries.iter().find_map(|e| {
        let matches = match (&e.id, id) {
            (ResourceId::Name(a), ResourceId::Name(b)) => a.to_uppercase() == b.to_uppercase(),
            (a, b) => a == b,
        };
        match &e.node {
            ResourceNode::Directory(d) if matches => Some(d),
            _ => None,
        }
    })
}
pub(super) fn find<'a>(
    m: &'a ModuleInfo,
    kind: &ResourceId,
    name: &ResourceId,
    language: u16,
) -> Result<&'a ResourceDataEntry, u32> {
    let tree = m.resources.as_ref().ok_or(1812u32)?;
    let kind = directory(tree, kind).ok_or(1813u32)?;
    let names = directory(kind, name).ok_or(1814u32)?;
    let with = |lang: u16| {
        names
            .entries
            .iter()
            .find(|e| e.id == ResourceId::Id(lang.into()))
    };
    // A request for a language gets that language. A request for "any" (0,
    // what LoadString, LoadMenu and the rest ask for) gets what the user's
    // language would: Tequila's user speaks US English, so English, then the
    // language-neutral one, then any English, then whatever comes first. (A
    // program with an Arabic menu listed first must not show it to them.)
    let selected = if language == 0 {
        with(USER_LANGUAGE)
            .or_else(|| with(0))
            .or_else(|| {
                names
                    .entries
                    .iter()
                    .find(|e| matches!(e.id, ResourceId::Id(l) if l & 0x3ff == PRIMARY_ENGLISH))
            })
            .or_else(|| names.entries.first())
    } else {
        with(language)
    }
    .ok_or(1815u32)?;
    let ResourceNode::Data(data) = &selected.node else {
        return Err(1812);
    };
    if u64::from(data.data_rva) + u64::from(data.size) > m.size as u64 {
        return Err(1812);
    }
    Ok(data)
}
// Stable opaque HRSRC values identify metadata, not the resource's data pointer.
fn entries(tree: &ResourceDirectory, out: &mut Vec<ResourceDataEntry>) {
    for e in &tree.entries {
        match &e.node {
            ResourceNode::Data(d) => out.push(d.clone()),
            ResourceNode::Directory(d) => entries(d, out),
        }
    }
}
fn all(modules: &[ModuleInfo]) -> Vec<(u64, ResourceDataEntry)> {
    let mut result = Vec::new();
    for m in modules {
        let mut data = Vec::new();
        if let Some(t) = &m.resources {
            entries(t, &mut data);
        }
        result.extend(data.into_iter().map(|d| (m.base, d)));
    }
    result
}
const FIRST: u64 = 0x0300_0000;

// Read only the selected counted string and the lengths preceding it. A corrupt
// length must never escape the resource's own extent, even within a valid image.
fn string_data<H: tequila_host::HostMemory>(
    host: &H,
    base: u64,
    size: u32,
    slot: u32,
) -> Result<(u64, Vec<u8>), u32> {
    let mut offset = 0u64;
    for index in 0..=slot {
        if offset + 2 > u64::from(size) {
            return Err(1812);
        }
        let mut length = [0; 2];
        host.read((base + offset) as usize, &mut length)
            .map_err(|_| 998u32)?;
        offset += 2;
        let bytes = u64::from(u16::from_le_bytes(length)) * 2;
        if offset + bytes > u64::from(size) {
            return Err(1812);
        }
        if index == slot {
            let mut data = vec![0; bytes as usize];
            if !data.is_empty() {
                host.read((base + offset) as usize, &mut data)
                    .map_err(|_| 998u32)?;
            }
            return Ok((base + offset, data));
        }
        offset += bytes;
    }
    Err(1812)
}

pub(super) fn register<'h, H: Host + Sync>(
    registry: &mut Registry<'h>,
    state: &Arc<ProcessState<'h, H>>,
) {
    for (function, wide) in [("LoadStringA", false), ("LoadStringW", true)] {
        let s = state.clone();
        registry.register(
            RESOURCE_STRING_LOAD,
            Evidence::Documented,
            &["user32.dll"],
            function,
            4,
            move |call| {
                let capacity = call.u64(3) as i32;
                if capacity < 0 || (!wide && capacity == 0) {
                    return fail(&s, call, 0, 87);
                }
                let modules = s.modules.lock().expect("modules mutex");
                let module = if call.u64(0) == 0 {
                    modules.first()
                } else {
                    modules.iter().find(|m| m.base == call.u64(0))
                };
                let Some(module) = module else {
                    return fail(&s, call, 0, 126);
                };
                let id = call.u64(1) as u32;
                let data = match find(
                    module,
                    &ResourceId::Id(6),
                    &ResourceId::Id((id >> 4) + 1),
                    0,
                ) {
                    Ok(data) => data,
                    Err(error) => return fail(&s, call, 0, error),
                };
                let (pointer, mut bytes) = match string_data(
                    s.host,
                    module.base + u64::from(data.data_rva),
                    data.size,
                    id & 15,
                ) {
                    Ok(value) => value,
                    Err(error) => return fail(&s, call, 0, error),
                };
                let count;
                if capacity == 0 {
                    count = bytes.len() / 2;
                    bytes = pointer.to_le_bytes().to_vec();
                } else {
                    if !wide {
                        let units: Vec<u16> = bytes
                            .chunks_exact(2)
                            .map(|b| u16::from_le_bytes([b[0], b[1]]))
                            .collect();
                        // Same provisional Latin-1 policy as other ANSI adapters.
                        bytes = String::from_utf16_lossy(&units)
                            .chars()
                            .map(|c| u8::try_from(c as u32).unwrap_or(b'?'))
                            .collect();
                    }
                    let unit = if wide { 2 } else { 1 };
                    bytes.truncate((capacity as usize - 1) * unit);
                    count = bytes.len() / unit;
                    bytes.extend(std::iter::repeat_n(0, unit));
                }
                if s.host.write(call.u64(2) as usize, &bytes).is_err() {
                    return fail(&s, call, 0, 998);
                }
                call.set_return_u64(count as u64);
            },
        );
    }
    for (function, wide) in [("FormatMessageA", false), ("FormatMessageW", true)] {
        let s = state.clone();
        registry.register(
            "MESSAGE.FORMAT",
            Evidence::Documented,
            DLLS,
            function,
            7,
            move |call| {
                const ALLOCATE_BUFFER: u32 = 0x0000_0100;
                const FROM_STRING: u32 = 0x0000_0400;
                const FROM_SYSTEM: u32 = 0x0000_1000;
                let (flags, source, message_id, output, capacity) = (
                    call.u64(0) as u32,
                    call.u64(1) as usize,
                    call.u64(2) as u32,
                    call.u64(4) as usize,
                    call.u64(5) as usize,
                );
                let text = if flags & FROM_STRING != 0 {
                    read_text(&s, wide, source as u64)
                } else if flags & FROM_SYSTEM != 0 {
                    Some(
                        match message_id {
                            2 => "The system cannot find the file specified.",
                            3 => "The system cannot find the path specified.",
                            5 => "Access is denied.",
                            6 => "The handle is invalid.",
                            87 => "The parameter is incorrect.",
                            122 => "The data area passed to a system call is too small.",
                            1812 => "The specified image file did not contain a resource section.",
                            0x8004_0154 => "Class not registered.",
                            _ => return call.set_return_u64(0),
                        }
                        .to_owned(),
                    )
                } else {
                    None
                };
                let Some(mut text) = text else {
                    s.set_last_error(1815);
                    return call.set_return_u64(0);
                };
                if text.ends_with("\r\n") {
                    text.truncate(text.len() - 2);
                }
                let mut bytes = super::window::encode(&text, wide);
                let unit = if wide { 2 } else { 1 };
                let length = bytes.len() / unit;
                bytes.extend(std::iter::repeat_n(0, unit));
                if output == 0 {
                    s.set_last_error(ERROR_NOACCESS);
                    return call.set_return_u64(0);
                }
                if flags & ALLOCATE_BUFFER != 0 {
                    let Ok(heap) = s.heaps.process_heap() else {
                        return call.set_return_u64(0);
                    };
                    let Ok(buffer) = s.heaps.alloc(heap, bytes.len(), false) else {
                        return call.set_return_u64(0);
                    };
                    if s.host.write(buffer, &bytes).is_err()
                        || s.host
                            .write(output, &(buffer as u64).to_le_bytes())
                            .is_err()
                    {
                        let _ = s.heaps.free(heap, buffer);
                        s.set_last_error(ERROR_NOACCESS);
                        return call.set_return_u64(0);
                    }
                } else {
                    if capacity == 0 {
                        return call.set_return_u64(0);
                    }
                    bytes.truncate(capacity.saturating_sub(1).saturating_mul(unit));
                    let copied = bytes.len() / unit;
                    bytes.extend(std::iter::repeat_n(0, unit));
                    if s.host.write(output, &bytes).is_err() {
                        s.set_last_error(ERROR_NOACCESS);
                        return call.set_return_u64(0);
                    }
                    return call.set_return_u64(copied as u64);
                }
                call.set_return_u64(length as u64);
            },
        );
    }
    for (function, wide) in [("GetModuleHandleA", false), ("GetModuleHandleW", true)] {
        let s = state.clone();
        registry.register(
            MODULE_GET,
            Evidence::Documented,
            DLLS,
            function,
            1,
            move |call| {
                let name = if call.u64(0) == 0 {
                    None
                } else {
                    let Some(mut name) = read_text(&s, wide, call.u64(0)) else {
                        return fail(&s, call, 0, 998);
                    };
                    name = name.to_lowercase();
                    if !name.contains('.') {
                        name.push_str(".dll");
                    }
                    Some(name)
                };
                let modules = s.modules.lock().expect("modules mutex");
                let found = match &name {
                    None => modules.first(),
                    Some(n) => modules.iter().find(|m| &m.name == n),
                };
                match found {
                    Some(m) => call.set_return_u64(m.base),
                    None => match name
                        .as_deref()
                        .and_then(|n| super::library::system_handle(&s, n))
                    {
                        Some(handle) => call.set_return_u64(handle),
                        None => fail(&s, call, 0, 126),
                    },
                }
            },
        );
    }
    let s = state.clone();
    registry.register(
        MODULE_GET,
        Evidence::Documented,
        DLLS,
        "GetModuleHandleExW",
        3,
        move |call| {
            let flags = call.u64(0) as u32;
            let value = call.u64(1);
            let found = if flags & 4 != 0 {
                s.modules
                    .lock()
                    .expect("modules mutex")
                    .iter()
                    .find(|m| value >= m.base && value < m.base.saturating_add(m.size as u64))
                    .map(|m| m.base)
            } else {
                let Some(mut name) = read_text(&s, true, value) else {
                    return fail(&s, call, 0, 998);
                };
                name = name.to_lowercase();
                if !name.contains('.') {
                    name.push_str(".dll");
                }
                let modules = s.modules.lock().expect("modules mutex");
                modules
                    .iter()
                    .find(|m| m.name == name)
                    .map(|m| m.base)
                    .or_else(|| super::library::system_handle(&s, &name))
            };
            let Some(handle) = found else {
                return fail(&s, call, 0, 126);
            };
            if call.u64(2) == 0
                || s.host
                    .write(call.u64(2) as usize, &handle.to_le_bytes())
                    .is_err()
            {
                return fail(&s, call, 0, 998);
            }
            call.set_return_u64(1);
        },
    );
    for (function, wide, ex) in [
        ("FindResourceA", false, false),
        ("FindResourceW", true, false),
        ("FindResourceExA", false, true),
        ("FindResourceExW", true, true),
    ] {
        let s = state.clone();
        registry.register(
            RESOURCE_FIND,
            Evidence::Documented,
            DLLS,
            function,
            if ex { 4 } else { 3 },
            move |call| {
                let (name, kind) = if ex {
                    (call.u64(2), call.u64(1))
                } else {
                    (call.u64(1), call.u64(2))
                };
                let (Some(name), Some(kind)) = (id(&s, wide, name), id(&s, wide, kind)) else {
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
                match find(
                    module,
                    &kind,
                    &name,
                    if ex { call.u64(3) as u16 } else { 0 },
                ) {
                    Ok(data) => {
                        let index = all(&modules)
                            .iter()
                            .position(|(base, d)| *base == module.base && d == data)
                            .expect("resource in tree");
                        call.set_return_u64(FIRST + index as u64);
                    }
                    Err(error) => fail(&s, call, 0, error),
                }
            },
        );
    }
    for function in ["LoadResource", "SizeofResource"] {
        let s = state.clone();
        registry.register(
            RESOURCE_LOAD,
            Evidence::Documented,
            DLLS,
            function,
            2,
            move |call| {
                let modules = s.modules.lock().expect("modules mutex");
                let base = if call.u64(0) == 0 {
                    modules.first().map(|m| m.base).unwrap_or(0)
                } else {
                    call.u64(0)
                };
                let resources = all(&modules);
                let found = call
                    .u64(1)
                    .checked_sub(FIRST)
                    .and_then(|i| usize::try_from(i).ok())
                    .and_then(|i| resources.get(i));
                let Some((owner, data)) = found.filter(|(owner, d)| {
                    *owner == base
                        && modules.iter().any(|m| {
                            m.base == *owner
                                && u64::from(d.data_rva) + u64::from(d.size) <= m.size as u64
                        })
                }) else {
                    return fail(&s, call, 0, 1812);
                };
                call.set_return_u64(if function == "SizeofResource" {
                    data.size.into()
                } else {
                    *owner + u64::from(data.data_rva)
                });
            },
        );
    }
    registry.register(
        RESOURCE_LOAD,
        Evidence::Documented,
        DLLS,
        "LockResource",
        1,
        |call| call.set_return_u64(call.u64(0)),
    );
    registry.register(
        RESOURCE_LOAD,
        Evidence::Documented,
        DLLS,
        "FreeResource",
        1,
        |call| call.set_return_u64(0),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use tequila_pe::ResourceEntry;
    #[test]
    fn counted_strings_stay_inside_the_resource_extent() {
        use tequila_host::{HostMemory, Protection};
        use tequila_host_linux::LinuxHostMemory;
        let host = LinuxHostMemory::new();
        let region = tequila_memory::MappedRegion::reserve(&host, 4096, None).unwrap();
        region.protect(0, 4096, Protection::READ_WRITE).unwrap();
        let base = region.base() as u64;
        host.write(base as usize, &[1, 0, 65, 0, 2, 0, 66, 0, 67, 0])
            .unwrap();
        assert_eq!(
            string_data(&host, base, 10, 1),
            Ok((base + 6, vec![66, 0, 67, 0]))
        );
        // Memory past the declared extent is readable, but is not resource data.
        assert_eq!(string_data(&host, base, 9, 1), Err(1812));
        assert_eq!(string_data(&host, base, 5, 1), Err(1812));
        assert_eq!(string_data(&host, base, 1, 0), Err(1812));
        host.write(base as usize, &[255, 255]).unwrap();
        assert_eq!(string_data(&host, base, 10, 0), Err(1812));
    }
    fn tree(id: u32, node: ResourceNode) -> ResourceDirectory {
        ResourceDirectory {
            characteristics: 0,
            time_date_stamp: 0,
            major_version: 0,
            minor_version: 0,
            entries: vec![ResourceEntry {
                id: ResourceId::Id(id),
                node,
            }],
        }
    }
    #[test]
    fn lookup_rejects_resource_data_outside_its_module() {
        let data = ResourceDataEntry {
            data_rva: u32::MAX,
            size: 4,
            code_page: 0,
        };
        let resources = tree(
            10,
            ResourceNode::Directory(tree(
                101,
                ResourceNode::Directory(tree(1033, ResourceNode::Data(data))),
            )),
        );
        let mut module = ModuleInfo {
            path: None,
            name: String::new(),
            base: 0x10000,
            size: 4096,
            entry_point: 0,
            resources: Some(resources),
            exports: Vec::new(),
            functions: Vec::new(),
            function_table_rva: 0,
            sections: Vec::new(),
        };
        assert_eq!(
            find(&module, &ResourceId::Id(10), &ResourceId::Id(101), 0),
            Err(1812)
        );
        assert_eq!(
            find(&module, &ResourceId::Id(11), &ResourceId::Id(101), 0),
            Err(1813)
        );
        module.resources = None;
        assert_eq!(
            find(&module, &ResourceId::Id(10), &ResourceId::Id(101), 0),
            Err(1812)
        );
    }

    #[test]
    fn a_request_for_any_language_gets_english_not_the_first_listed() {
        // Languages listed Arabic (1), German (0x407), neutral (0), US English (0x409).
        let entry = |lang: u32, rva: u32| ResourceEntry {
            id: ResourceId::Id(lang),
            node: ResourceNode::Data(ResourceDataEntry {
                data_rva: rva,
                size: 4,
                code_page: 0,
            }),
        };
        let names = |entries| ResourceDirectory {
            characteristics: 0,
            time_date_stamp: 0,
            major_version: 0,
            minor_version: 0,
            entries,
        };
        let module = |langs: Vec<ResourceEntry>| ModuleInfo {
            path: None,
            name: String::new(),
            base: 0x10000,
            size: 4096,
            entry_point: 0,
            resources: Some(tree(
                4,
                ResourceNode::Directory(tree(1, ResourceNode::Directory(names(langs)))),
            )),
            exports: Vec::new(),
            functions: Vec::new(),
            function_table_rva: 0,
            sections: Vec::new(),
        };
        let chosen = |m: &ModuleInfo, language| {
            find(m, &ResourceId::Id(4), &ResourceId::Id(1), language).map(|d| d.data_rva)
        };
        let all = module(vec![
            entry(1, 10),
            entry(0x407, 20),
            entry(0, 30),
            entry(0x409, 40),
        ]);
        assert_eq!(chosen(&all, 0), Ok(40), "US English first");
        assert_eq!(chosen(&all, 0x407), Ok(20), "a language asked for by name");
        assert_eq!(
            chosen(&all, 0x40c),
            Err(1815),
            "and not another when it is not there"
        );
        let no_us = module(vec![
            entry(1, 10),
            entry(0x407, 20),
            entry(0, 30),
            entry(0x809, 50),
        ]);
        assert_eq!(chosen(&no_us, 0), Ok(30), "then neutral");
        let english = module(vec![entry(1, 10), entry(0x809, 50)]);
        assert_eq!(chosen(&english, 0), Ok(50), "then any English");
        let other = module(vec![entry(1, 10), entry(0x407, 20)]);
        assert_eq!(chosen(&other, 0), Ok(10), "then the first");
    }
}
