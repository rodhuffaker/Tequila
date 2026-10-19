//! Basic COM apartment and activation behaviors.
//!
//! These keep applications which probe optional COM classes on their
//! documented failure path. Tequila does not register classes it cannot
//! provide.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use tequila_host::Host;

use super::state::ProcessState;
use crate::{evidence::Evidence, registry::Registry};

const DLLS: &[&str] = &["ole32.dll"];
const S_OK: u64 = 0;
const E_POINTER: u64 = 0x8000_4003;
const E_NOINTERFACE: u64 = 0x8000_4002;
const E_INVALIDARG: u64 = 0x8007_0057;
const E_OUTOFMEMORY: u64 = 0x8007_000e;
const REGDB_E_CLASSNOTREG: u32 = 0x8004_0154;
// RootsMagic probes this optional class to learn Windows network status.
const CLSID_NETWORK_LIST_MANAGER: [u8; 16] = [
    0x01, 0x0c, 0xb0, 0xdc, 0x0f, 0x57, 0x9b, 0x4a, 0x8d, 0x69, 0x19, 0x9f, 0xdb, 0xa5, 0x72, 0x3b,
];
const CLSID_SPELL_CHECKER_FACTORY: [u8; 16] = [
    0x53, 0x66, 0xb3, 0x7a, 0x96, 0x17, 0x4b, 0x48, 0xbd, 0xfa, 0xe7, 0x4f, 0x1d, 0xb7, 0xc1, 0xdc,
];
const IID_SPELL_CHECKER_FACTORY: [u8; 16] = [
    0x9d, 0x8a, 0x01, 0x8e, 0x15, 0x24, 0x77, 0x46, 0xbf, 0x08, 0x79, 0x4e, 0xa6, 0x1f, 0x94, 0xbb,
];
const CLSID_WEB_BROWSER: [u8; 16] = [
    0x61, 0xf9, 0x56, 0x88, 0x0a, 0x34, 0xd0, 0x11, 0xa9, 0x6b, 0x00, 0xc0, 0x4f, 0xd7, 0x05, 0xa2,
];
const IID_IUNKNOWN: [u8; 16] = [
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46,
];
const IID_IOLE_OBJECT: [u8; 16] = [
    0x12, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46,
];
const IID_IPERSIST_STREAM_INIT: [u8; 16] = [
    0x80, 0x23, 0xd5, 0x7f, 0x07, 0x4e, 0x1b, 0x10, 0xae, 0x2d, 0x08, 0x00, 0x2b, 0x2e, 0xc7, 0x13,
];
const IID_IOLE_CONTROL: [u8; 16] = [
    0x88, 0xb2, 0x96, 0xb1, 0xb4, 0xba, 0x1a, 0x10, 0xb6, 0x9c, 0x00, 0xaa, 0x00, 0x34, 0x1d, 0x07,
];
const IID_IDISPATCH: [u8; 16] = [
    0x00, 0x04, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46,
];
const IID_ICONNECTION_POINT_CONTAINER: [u8; 16] = [
    0x84, 0xb2, 0x96, 0xb1, 0xb4, 0xba, 0x1a, 0x10, 0xb6, 0x9c, 0x00, 0xaa, 0x00, 0x34, 0x1d, 0x07,
];
const IID_IWEB_BROWSER2: [u8; 16] = [
    0x61, 0x16, 0x0c, 0xd3, 0xaf, 0xcd, 0xd0, 0x11, 0x8a, 0x3e, 0x00, 0xc0, 0x4f, 0xc9, 0xe2, 0x6e,
];
const MAX_MULTI_QI: usize = 64;
static NEXT_GUID: AtomicU64 = AtomicU64::new(1);

fn allocate_network_list_manager<H: Host + Sync>(
    state: &ProcessState<'_, H>,
) -> Option<(usize, usize)> {
    let names = [
        "NlmQueryInterface",
        "NlmAddRef",
        "NlmRelease",
        "NlmNetworkMethod",
        "NlmGetNetwork",
        "NlmNetworkMethod",
        "NlmNetworkMethod",
        "NlmNetworkMethod",
        "NlmNetworkMethod",
        "NlmNetworkMethod",
    ];
    let methods: Vec<u64> = names
        .iter()
        .map(|name| {
            state
                .symbols
                .lock()
                .expect("symbols mutex")
                .get(&("ole32.dll".to_string(), (*name).to_string()))
                .copied()
                .unwrap_or(0)
        })
        .collect();
    if methods.contains(&0) {
        return None;
    }
    let heap = state.heaps.process_heap().ok()?;
    let manager = state.heaps.alloc(heap, 16, true).ok()?;
    let network = state.heaps.alloc(heap, 8, true).ok()?;
    let manager_vtable = state.heaps.alloc(heap, methods.len() * 8, true).ok()?;
    let network_vtable = state.heaps.alloc(heap, methods.len() * 8, true).ok()?;
    let table: Vec<u8> = methods.iter().flat_map(|p| p.to_le_bytes()).collect();
    if state.host.write(manager_vtable, &table).is_err()
        || state.host.write(network_vtable, &table).is_err()
        || state
            .host
            .write(manager, &(manager_vtable as u64).to_le_bytes())
            .is_err()
        || state
            .host
            .write(network, &(network_vtable as u64).to_le_bytes())
            .is_err()
    {
        return None;
    }
    Some((manager, network))
}

fn allocate_spell_checker_factory<H: Host + Sync>(state: &ProcessState<'_, H>) -> Option<usize> {
    let names = [
        "SpellFactoryQueryInterface",
        "SpellFactoryAddRef",
        "SpellFactoryRelease",
        "SpellFactoryGetSupportedLanguages",
        "SpellFactoryIsSupported",
        "SpellFactoryCreateSpellChecker",
    ];
    let methods: Vec<u64> = names
        .iter()
        .map(|name| {
            state
                .symbols
                .lock()
                .expect("symbols mutex")
                .get(&("ole32.dll".to_string(), (*name).to_string()))
                .copied()
                .unwrap_or(0)
        })
        .collect();
    if methods.contains(&0) {
        return None;
    }
    let heap = state.heaps.process_heap().ok()?;
    let object = state.heaps.alloc(heap, 8, true).ok()?;
    let vtable = state.heaps.alloc(heap, methods.len() * 8, true).ok()?;
    let table: Vec<u8> = methods.iter().flat_map(|p| p.to_le_bytes()).collect();
    if state.host.write(vtable, &table).is_err()
        || state
            .host
            .write(object, &(vtable as u64).to_le_bytes())
            .is_err()
    {
        return None;
    }
    Some(object)
}

fn allocate_empty_string_enum<H: Host + Sync>(state: &ProcessState<'_, H>) -> Option<usize> {
    let names = [
        "SpellEnumQueryInterface",
        "SpellEnumAddRef",
        "SpellEnumRelease",
        "SpellEnumNext",
        "SpellEnumSkip",
        "SpellEnumReset",
        "SpellEnumClone",
    ];
    let methods: Vec<u64> = names
        .iter()
        .map(|name| {
            state
                .symbols
                .lock()
                .expect("symbols mutex")
                .get(&("ole32.dll".to_string(), (*name).to_string()))
                .copied()
                .unwrap_or(0)
        })
        .collect();
    if methods.contains(&0) {
        return None;
    }
    let heap = state.heaps.process_heap().ok()?;
    let object = state.heaps.alloc(heap, 8, true).ok()?;
    let vtable = state.heaps.alloc(heap, methods.len() * 8, true).ok()?;
    let table: Vec<u8> = methods.iter().flat_map(|p| p.to_le_bytes()).collect();
    if state.host.write(vtable, &table).is_err()
        || state
            .host
            .write(object, &(vtable as u64).to_le_bytes())
            .is_err()
    {
        return None;
    }
    Some(object)
}

fn allocate_browser_ole_object<H: Host + Sync>(state: &ProcessState<'_, H>) -> Option<usize> {
    let ole_names = [
        "BrowserQueryInterface",
        "BrowserAddRef",
        "BrowserRelease",
        "BrowserSetClientSite",
        "BrowserGetClientSite",
        "BrowserSetHostNames",
        "BrowserClose",
        "BrowserSetMoniker",
        "BrowserGetMoniker",
        "BrowserInitFromData",
        "BrowserGetClipboardData",
        "BrowserDoVerb",
        "BrowserEnumVerbs",
        "BrowserUpdate",
        "BrowserIsUpToDate",
        "BrowserGetUserClassID",
        "BrowserGetUserType",
        "BrowserSetExtent",
        "BrowserGetExtent",
        "BrowserAdvise",
        "BrowserUnadvise",
        "BrowserEnumAdvise",
        "BrowserGetMiscStatus",
        "BrowserSetColorScheme",
    ];
    let persist_names = [
        "BrowserPersistQueryInterface",
        "BrowserPersistAddRef",
        "BrowserPersistRelease",
        "BrowserPersistGetClassID",
        "BrowserPersistIsDirty",
        "BrowserPersistLoad",
        "BrowserPersistSave",
        "BrowserPersistGetSizeMax",
        "BrowserPersistInitNew",
    ];
    let control_names = [
        "BrowserControlQueryInterface",
        "BrowserControlAddRef",
        "BrowserControlRelease",
        "BrowserControlGetControlInfo",
        "BrowserControlOnMnemonic",
        "BrowserControlOnAmbientPropertyChange",
        "BrowserControlFreezeEvents",
    ];
    let dispatch_names = [
        "BrowserDispatchQueryInterface",
        "BrowserDispatchAddRef",
        "BrowserDispatchRelease",
        "BrowserDispatchGetTypeInfoCount",
        "BrowserDispatchGetTypeInfo",
        "BrowserDispatchGetIDsOfNames",
        "BrowserDispatchInvoke",
    ];
    let connection_names = [
        "BrowserConnectionQueryInterface",
        "BrowserConnectionAddRef",
        "BrowserConnectionRelease",
        "BrowserConnectionEnumPoints",
        "BrowserConnectionFindPoint",
    ];
    let mut web_names = vec![
        "BrowserWebQueryInterface",
        "BrowserWebAddRef",
        "BrowserWebRelease",
        "BrowserDispatchGetTypeInfoCount",
        "BrowserDispatchGetTypeInfo",
        "BrowserDispatchGetIDsOfNames",
        "BrowserDispatchInvoke",
    ];
    web_names.extend((0..64).map(|_| "BrowserWebGeneric"));
    web_names[11] = "BrowserWebNavigate";
    web_names[31] = "BrowserWebBusy";
    web_names[32] = "BrowserWebReadyState";
    web_names[49] = "BrowserWebNavigate2";
    let resolve = |names: &[&str]| -> Vec<u64> {
        names
            .iter()
            .map(|name| {
                state
                    .symbols
                    .lock()
                    .expect("symbols mutex")
                    .get(&("ole32.dll".to_string(), (*name).to_string()))
                    .copied()
                    .unwrap_or(0)
            })
            .collect()
    };
    let ole_methods = resolve(&ole_names);
    let persist_methods = resolve(&persist_names);
    let control_methods = resolve(&control_names);
    let dispatch_methods = resolve(&dispatch_names);
    let connection_methods = resolve(&connection_names);
    let web_methods = resolve(&web_names);
    if ole_methods.contains(&0)
        || persist_methods.contains(&0)
        || control_methods.contains(&0)
        || dispatch_methods.contains(&0)
        || connection_methods.contains(&0)
        || web_methods.contains(&0)
    {
        return None;
    }
    let heap = state.heaps.process_heap().ok()?;
    let object = state.heaps.alloc(heap, 48, true).ok()?;
    let ole_vtable = state.heaps.alloc(heap, ole_methods.len() * 8, true).ok()?;
    let persist_vtable = state
        .heaps
        .alloc(heap, persist_methods.len() * 8, true)
        .ok()?;
    let control_vtable = state
        .heaps
        .alloc(heap, control_methods.len() * 8, true)
        .ok()?;
    let dispatch_vtable = state
        .heaps
        .alloc(heap, dispatch_methods.len() * 8, true)
        .ok()?;
    let connection_vtable = state
        .heaps
        .alloc(heap, connection_methods.len() * 8, true)
        .ok()?;
    let web_vtable = state.heaps.alloc(heap, web_methods.len() * 8, true).ok()?;
    let ole_table: Vec<u8> = ole_methods.iter().flat_map(|p| p.to_le_bytes()).collect();
    let persist_table: Vec<u8> = persist_methods
        .iter()
        .flat_map(|p| p.to_le_bytes())
        .collect();
    let control_table: Vec<u8> = control_methods
        .iter()
        .flat_map(|p| p.to_le_bytes())
        .collect();
    let dispatch_table: Vec<u8> = dispatch_methods
        .iter()
        .flat_map(|p| p.to_le_bytes())
        .collect();
    let connection_table: Vec<u8> = connection_methods
        .iter()
        .flat_map(|p| p.to_le_bytes())
        .collect();
    let web_table: Vec<u8> = web_methods.iter().flat_map(|p| p.to_le_bytes()).collect();
    if state.host.write(ole_vtable, &ole_table).is_err()
        || state.host.write(persist_vtable, &persist_table).is_err()
        || state.host.write(control_vtable, &control_table).is_err()
        || state.host.write(dispatch_vtable, &dispatch_table).is_err()
        || state
            .host
            .write(connection_vtable, &connection_table)
            .is_err()
        || state.host.write(web_vtable, &web_table).is_err()
        || state
            .host
            .write(object, &(ole_vtable as u64).to_le_bytes())
            .is_err()
        || state
            .host
            .write(object + 8, &(persist_vtable as u64).to_le_bytes())
            .is_err()
        || state
            .host
            .write(object + 16, &(control_vtable as u64).to_le_bytes())
            .is_err()
        || state
            .host
            .write(object + 24, &(dispatch_vtable as u64).to_le_bytes())
            .is_err()
        || state
            .host
            .write(object + 32, &(connection_vtable as u64).to_le_bytes())
            .is_err()
        || state
            .host
            .write(object + 40, &(web_vtable as u64).to_le_bytes())
            .is_err()
    {
        return None;
    }
    Some(object)
}

pub(super) fn register<'h, H: Host + Sync>(
    registry: &mut Registry<'h>,
    state: &Arc<ProcessState<'h, H>>,
) {
    for (symbol, argc) in [
        ("NlmQueryInterface", 3),
        ("NlmAddRef", 1),
        ("NlmRelease", 1),
        ("NlmGetNetwork", 3),
        ("NlmNetworkMethod", 3),
    ] {
        let s = state.clone();
        registry.register(
            "COM.NETWORK.STUB",
            Evidence::Inferred,
            DLLS,
            symbol,
            argc,
            move |call| match symbol {
                "NlmQueryInterface" => {
                    let this = call.u64(0);
                    let out = call.u64(2) as usize;
                    if out == 0 || s.host.write(out, &this.to_le_bytes()).is_err() {
                        call.set_return_u64(E_POINTER);
                    } else {
                        call.set_return_u64(S_OK);
                    }
                }
                "NlmAddRef" | "NlmRelease" => call.set_return_u64(1),
                "NlmGetNetwork" => {
                    let this = call.u64(0) as usize;
                    let out = call.u64(2) as usize;
                    let mut network = [0u8; 8];
                    if out == 0
                        || s.host.read(this + 8, &mut network).is_err()
                        || s.host.write(out, &network).is_err()
                    {
                        call.set_return_u64(E_POINTER);
                    } else {
                        call.set_return_u64(S_OK);
                    }
                }
                _ => call.set_return_u64(S_OK),
            },
        );
    }
    for (symbol, argc) in [
        ("SpellFactoryQueryInterface", 3),
        ("SpellFactoryAddRef", 1),
        ("SpellFactoryRelease", 1),
        ("SpellFactoryGetSupportedLanguages", 2),
        ("SpellFactoryIsSupported", 3),
        ("SpellFactoryCreateSpellChecker", 3),
        ("SpellEnumQueryInterface", 3),
        ("SpellEnumAddRef", 1),
        ("SpellEnumRelease", 1),
        ("SpellEnumNext", 4),
        ("SpellEnumSkip", 2),
        ("SpellEnumReset", 1),
        ("SpellEnumClone", 2),
        ("BrowserQueryInterface", 3),
        ("BrowserAddRef", 1),
        ("BrowserRelease", 1),
        ("BrowserSetClientSite", 2),
        ("BrowserGetClientSite", 2),
        ("BrowserSetHostNames", 3),
        ("BrowserClose", 2),
        ("BrowserSetMoniker", 3),
        ("BrowserGetMoniker", 4),
        ("BrowserInitFromData", 4),
        ("BrowserGetClipboardData", 3),
        ("BrowserDoVerb", 7),
        ("BrowserEnumVerbs", 2),
        ("BrowserUpdate", 1),
        ("BrowserIsUpToDate", 1),
        ("BrowserGetUserClassID", 2),
        ("BrowserGetUserType", 3),
        ("BrowserSetExtent", 3),
        ("BrowserGetExtent", 3),
        ("BrowserAdvise", 3),
        ("BrowserUnadvise", 2),
        ("BrowserEnumAdvise", 2),
        ("BrowserGetMiscStatus", 3),
        ("BrowserSetColorScheme", 2),
        ("BrowserPersistQueryInterface", 3),
        ("BrowserPersistAddRef", 1),
        ("BrowserPersistRelease", 1),
        ("BrowserPersistGetClassID", 2),
        ("BrowserPersistIsDirty", 1),
        ("BrowserPersistLoad", 3),
        ("BrowserPersistSave", 3),
        ("BrowserPersistGetSizeMax", 2),
        ("BrowserPersistInitNew", 1),
        ("BrowserControlQueryInterface", 3),
        ("BrowserControlAddRef", 1),
        ("BrowserControlRelease", 1),
        ("BrowserControlGetControlInfo", 2),
        ("BrowserControlOnMnemonic", 2),
        ("BrowserControlOnAmbientPropertyChange", 2),
        ("BrowserControlFreezeEvents", 2),
        ("BrowserDispatchQueryInterface", 3),
        ("BrowserDispatchAddRef", 1),
        ("BrowserDispatchRelease", 1),
        ("BrowserDispatchGetTypeInfoCount", 2),
        ("BrowserDispatchGetTypeInfo", 4),
        ("BrowserDispatchGetIDsOfNames", 6),
        ("BrowserDispatchInvoke", 9),
        ("BrowserConnectionQueryInterface", 3),
        ("BrowserConnectionAddRef", 1),
        ("BrowserConnectionRelease", 1),
        ("BrowserConnectionEnumPoints", 2),
        ("BrowserConnectionFindPoint", 3),
        ("BrowserWebQueryInterface", 3),
        ("BrowserWebAddRef", 1),
        ("BrowserWebRelease", 1),
        ("BrowserWebGeneric", 1),
        ("BrowserWebNavigate", 6),
        ("BrowserWebNavigate2", 6),
        ("BrowserWebBusy", 2),
        ("BrowserWebReadyState", 2),
    ] {
        let s = state.clone();
        registry.register(
            "COM.SPELLCHECK.UNAVAILABLE",
            Evidence::Documented,
            DLLS,
            symbol,
            argc,
            move |call| match symbol {
                "SpellFactoryQueryInterface" => {
                    let output = call.u64(2) as usize;
                    if output == 0 || s.host.write(output, &call.u64(0).to_le_bytes()).is_err() {
                        call.set_return_u64(E_POINTER);
                    } else {
                        call.set_return_u64(S_OK);
                    }
                }
                "SpellFactoryAddRef" | "SpellFactoryRelease" => call.set_return_u64(1),
                "SpellFactoryGetSupportedLanguages" => {
                    let output = call.u64(1) as usize;
                    let Some(enumerator) = allocate_empty_string_enum(&s) else {
                        return call.set_return_u64(E_OUTOFMEMORY);
                    };
                    if output == 0
                        || s.host
                            .write(output, &(enumerator as u64).to_le_bytes())
                            .is_err()
                    {
                        call.set_return_u64(E_POINTER);
                    } else {
                        call.set_return_u64(S_OK);
                    }
                }
                "SpellFactoryIsSupported" => {
                    let output = call.u64(2) as usize;
                    if output == 0 || s.host.write(output, &0u32.to_le_bytes()).is_err() {
                        call.set_return_u64(E_POINTER);
                    } else {
                        call.set_return_u64(S_OK);
                    }
                }
                "SpellFactoryCreateSpellChecker" => {
                    let output = call.u64(2) as usize;
                    if output == 0 || s.host.write(output, &0u64.to_le_bytes()).is_err() {
                        call.set_return_u64(E_POINTER);
                    } else {
                        call.set_return_u64(0x8004_500au64);
                    }
                }
                "SpellEnumQueryInterface" => {
                    let output = call.u64(2) as usize;
                    if output == 0 || s.host.write(output, &call.u64(0).to_le_bytes()).is_err() {
                        call.set_return_u64(E_POINTER);
                    } else {
                        call.set_return_u64(S_OK);
                    }
                }
                "SpellEnumAddRef" | "SpellEnumRelease" => call.set_return_u64(1),
                "SpellEnumNext" => {
                    let fetched = call.u64(3) as usize;
                    if fetched != 0 && s.host.write(fetched, &0u32.to_le_bytes()).is_err() {
                        call.set_return_u64(E_POINTER);
                    } else {
                        call.set_return_u64(1); // S_FALSE: the empty enum has no next item.
                    }
                }
                "SpellEnumSkip" => call.set_return_u64(1), // S_FALSE: nothing to skip.
                "SpellEnumReset" => call.set_return_u64(S_OK),
                "SpellEnumClone" => {
                    let output = call.u64(1) as usize;
                    let Some(enumerator) = allocate_empty_string_enum(&s) else {
                        return call.set_return_u64(E_OUTOFMEMORY);
                    };
                    if output == 0
                        || s.host
                            .write(output, &(enumerator as u64).to_le_bytes())
                            .is_err()
                    {
                        call.set_return_u64(E_POINTER);
                    } else {
                        call.set_return_u64(S_OK);
                    }
                }
                "BrowserQueryInterface" => {
                    let (iid_ptr, output) = (call.u64(1) as usize, call.u64(2) as usize);
                    let mut iid = [0u8; 16];
                    if iid_ptr == 0 || output == 0 || s.host.read(iid_ptr, &mut iid).is_err() {
                        call.set_return_u64(E_POINTER);
                    } else if iid == IID_IUNKNOWN || iid == IID_IOLE_OBJECT {
                        if s.host.write(output, &call.u64(0).to_le_bytes()).is_err() {
                            call.set_return_u64(E_POINTER);
                        } else {
                            call.set_return_u64(S_OK);
                        }
                    } else if iid == IID_IPERSIST_STREAM_INIT {
                        if s.host
                            .write(output, &(call.u64(0) + 8).to_le_bytes())
                            .is_err()
                        {
                            call.set_return_u64(E_POINTER);
                        } else {
                            call.set_return_u64(S_OK);
                        }
                    } else if iid == IID_IOLE_CONTROL {
                        if s.host
                            .write(output, &(call.u64(0) + 16).to_le_bytes())
                            .is_err()
                        {
                            call.set_return_u64(E_POINTER);
                        } else {
                            call.set_return_u64(S_OK);
                        }
                    } else if iid == IID_IDISPATCH {
                        if s.host
                            .write(output, &(call.u64(0) + 24).to_le_bytes())
                            .is_err()
                        {
                            call.set_return_u64(E_POINTER);
                        } else {
                            call.set_return_u64(S_OK);
                        }
                    } else if iid == IID_ICONNECTION_POINT_CONTAINER {
                        if s.host
                            .write(output, &(call.u64(0) + 32).to_le_bytes())
                            .is_err()
                        {
                            call.set_return_u64(E_POINTER);
                        } else {
                            call.set_return_u64(S_OK);
                        }
                    } else if iid == IID_IWEB_BROWSER2 {
                        if s.host
                            .write(output, &(call.u64(0) + 40).to_le_bytes())
                            .is_err()
                        {
                            call.set_return_u64(E_POINTER);
                        } else {
                            call.set_return_u64(S_OK);
                        }
                    } else {
                        let _ = s.host.write(output, &0u64.to_le_bytes());
                        call.set_return_u64(E_NOINTERFACE);
                    }
                }
                "BrowserAddRef" | "BrowserRelease" => call.set_return_u64(1),
                "BrowserPersistQueryInterface" => {
                    let (iid_ptr, output) = (call.u64(1) as usize, call.u64(2) as usize);
                    let mut iid = [0u8; 16];
                    if iid_ptr == 0 || output == 0 || s.host.read(iid_ptr, &mut iid).is_err() {
                        call.set_return_u64(E_POINTER);
                    } else if iid == IID_IPERSIST_STREAM_INIT {
                        if s.host.write(output, &call.u64(0).to_le_bytes()).is_err() {
                            call.set_return_u64(E_POINTER);
                        } else {
                            call.set_return_u64(S_OK);
                        }
                    } else if iid == IID_IUNKNOWN || iid == IID_IOLE_OBJECT {
                        if s.host
                            .write(output, &(call.u64(0) - 8).to_le_bytes())
                            .is_err()
                        {
                            call.set_return_u64(E_POINTER);
                        } else {
                            call.set_return_u64(S_OK);
                        }
                    } else if iid == IID_IOLE_CONTROL {
                        if s.host
                            .write(output, &(call.u64(0) + 8).to_le_bytes())
                            .is_err()
                        {
                            call.set_return_u64(E_POINTER);
                        } else {
                            call.set_return_u64(S_OK);
                        }
                    } else if iid == IID_IDISPATCH {
                        if s.host
                            .write(output, &(call.u64(0) + 16).to_le_bytes())
                            .is_err()
                        {
                            call.set_return_u64(E_POINTER);
                        } else {
                            call.set_return_u64(S_OK);
                        }
                    } else if iid == IID_ICONNECTION_POINT_CONTAINER {
                        if s.host
                            .write(output, &(call.u64(0) + 24).to_le_bytes())
                            .is_err()
                        {
                            call.set_return_u64(E_POINTER);
                        } else {
                            call.set_return_u64(S_OK);
                        }
                    } else if iid == IID_IWEB_BROWSER2 {
                        if s.host
                            .write(output, &(call.u64(0) + 32).to_le_bytes())
                            .is_err()
                        {
                            call.set_return_u64(E_POINTER);
                        } else {
                            call.set_return_u64(S_OK);
                        }
                    } else {
                        let _ = s.host.write(output, &0u64.to_le_bytes());
                        call.set_return_u64(E_NOINTERFACE);
                    }
                }
                "BrowserPersistAddRef" | "BrowserPersistRelease" => call.set_return_u64(1),
                "BrowserPersistGetClassID" => {
                    let output = call.u64(1) as usize;
                    if output == 0 || s.host.write(output, &CLSID_WEB_BROWSER).is_err() {
                        call.set_return_u64(E_POINTER);
                    } else {
                        call.set_return_u64(S_OK);
                    }
                }
                "BrowserPersistIsDirty" => call.set_return_u64(1), // S_FALSE
                "BrowserPersistLoad" | "BrowserPersistSave" | "BrowserPersistInitNew" => {
                    call.set_return_u64(S_OK)
                }
                "BrowserPersistGetSizeMax" => {
                    let output = call.u64(1) as usize;
                    if output == 0 || s.host.write(output, &[0; 8]).is_err() {
                        call.set_return_u64(E_POINTER);
                    } else {
                        call.set_return_u64(S_OK);
                    }
                }
                "BrowserDispatchQueryInterface" => {
                    let (iid_ptr, output) = (call.u64(1) as usize, call.u64(2) as usize);
                    let mut iid = [0u8; 16];
                    if iid_ptr == 0 || output == 0 || s.host.read(iid_ptr, &mut iid).is_err() {
                        call.set_return_u64(E_POINTER);
                    } else {
                        let offset = match iid {
                            IID_IDISPATCH => Some(0),
                            IID_ICONNECTION_POINT_CONTAINER => Some(8),
                            IID_IWEB_BROWSER2 => Some(16),
                            IID_IOLE_CONTROL => Some(-8),
                            IID_IPERSIST_STREAM_INIT => Some(-16),
                            IID_IUNKNOWN | IID_IOLE_OBJECT => Some(-24),
                            _ => None,
                        };
                        if let Some(offset) = offset {
                            let this = call.u64(0) as i64;
                            if s.host
                                .write(output, &(this + offset).to_le_bytes())
                                .is_err()
                            {
                                call.set_return_u64(E_POINTER);
                            } else {
                                call.set_return_u64(S_OK);
                            }
                        } else {
                            let _ = s.host.write(output, &0u64.to_le_bytes());
                            call.set_return_u64(E_NOINTERFACE);
                        }
                    }
                }
                "BrowserDispatchAddRef" | "BrowserDispatchRelease" => call.set_return_u64(1),
                "BrowserDispatchGetTypeInfoCount" => {
                    let output = call.u64(1) as usize;
                    if output == 0 || s.host.write(output, &0u32.to_le_bytes()).is_err() {
                        call.set_return_u64(E_POINTER);
                    } else {
                        call.set_return_u64(S_OK);
                    }
                }
                "BrowserDispatchGetTypeInfo" => {
                    let output = call.u64(3) as usize;
                    if output == 0 || s.host.write(output, &0u64.to_le_bytes()).is_err() {
                        call.set_return_u64(E_POINTER);
                    } else {
                        call.set_return_u64(0x8000_4001); // E_NOTIMPL
                    }
                }
                "BrowserDispatchGetIDsOfNames" => {
                    let (count, output) = (call.u64(2) as usize, call.u64(4) as usize);
                    let Some(size) = count.checked_mul(4).filter(|size| *size <= 4096) else {
                        return call.set_return_u64(E_INVALIDARG);
                    };
                    if output == 0 || s.host.write(output, &vec![0; size]).is_err() {
                        call.set_return_u64(E_POINTER);
                    } else {
                        call.set_return_u64(S_OK);
                    }
                }
                "BrowserDispatchInvoke" => {
                    let result = call.u64(6) as usize;
                    let arg_error = call.u64(8) as usize;
                    if (result != 0 && s.host.write(result, &[0; 16]).is_err())
                        || (arg_error != 0 && s.host.write(arg_error, &0u32.to_le_bytes()).is_err())
                    {
                        call.set_return_u64(E_POINTER);
                    } else {
                        call.set_return_u64(S_OK);
                    }
                }
                "BrowserControlQueryInterface" => {
                    let (iid_ptr, output) = (call.u64(1) as usize, call.u64(2) as usize);
                    let mut iid = [0u8; 16];
                    if iid_ptr == 0 || output == 0 || s.host.read(iid_ptr, &mut iid).is_err() {
                        call.set_return_u64(E_POINTER);
                    } else if iid == IID_IOLE_CONTROL {
                        if s.host.write(output, &call.u64(0).to_le_bytes()).is_err() {
                            call.set_return_u64(E_POINTER);
                        } else {
                            call.set_return_u64(S_OK);
                        }
                    } else if iid == IID_IDISPATCH {
                        if s.host
                            .write(output, &(call.u64(0) + 8).to_le_bytes())
                            .is_err()
                        {
                            call.set_return_u64(E_POINTER);
                        } else {
                            call.set_return_u64(S_OK);
                        }
                    } else if iid == IID_ICONNECTION_POINT_CONTAINER {
                        if s.host
                            .write(output, &(call.u64(0) + 16).to_le_bytes())
                            .is_err()
                        {
                            call.set_return_u64(E_POINTER);
                        } else {
                            call.set_return_u64(S_OK);
                        }
                    } else if iid == IID_IWEB_BROWSER2 {
                        if s.host
                            .write(output, &(call.u64(0) + 24).to_le_bytes())
                            .is_err()
                        {
                            call.set_return_u64(E_POINTER);
                        } else {
                            call.set_return_u64(S_OK);
                        }
                    } else if iid == IID_IPERSIST_STREAM_INIT {
                        if s.host
                            .write(output, &(call.u64(0) - 8).to_le_bytes())
                            .is_err()
                        {
                            call.set_return_u64(E_POINTER);
                        } else {
                            call.set_return_u64(S_OK);
                        }
                    } else if iid == IID_IUNKNOWN || iid == IID_IOLE_OBJECT {
                        if s.host
                            .write(output, &(call.u64(0) - 16).to_le_bytes())
                            .is_err()
                        {
                            call.set_return_u64(E_POINTER);
                        } else {
                            call.set_return_u64(S_OK);
                        }
                    } else {
                        let _ = s.host.write(output, &0u64.to_le_bytes());
                        call.set_return_u64(E_NOINTERFACE);
                    }
                }
                "BrowserControlAddRef" | "BrowserControlRelease" => call.set_return_u64(1),
                "BrowserControlGetControlInfo" => {
                    let output = call.u64(1) as usize;
                    let mut info = [0u8; 24];
                    info[..4].copy_from_slice(&24u32.to_le_bytes());
                    if output == 0 || s.host.write(output, &info).is_err() {
                        call.set_return_u64(E_POINTER);
                    } else {
                        call.set_return_u64(S_OK);
                    }
                }
                "BrowserControlOnMnemonic"
                | "BrowserControlOnAmbientPropertyChange"
                | "BrowserControlFreezeEvents" => call.set_return_u64(S_OK),
                "BrowserConnectionQueryInterface" => {
                    let (iid_ptr, output) = (call.u64(1) as usize, call.u64(2) as usize);
                    let mut iid = [0u8; 16];
                    if iid_ptr == 0 || output == 0 || s.host.read(iid_ptr, &mut iid).is_err() {
                        call.set_return_u64(E_POINTER);
                    } else {
                        let offset = match iid {
                            IID_ICONNECTION_POINT_CONTAINER => Some(0),
                            IID_IWEB_BROWSER2 => Some(8),
                            IID_IDISPATCH => Some(-8),
                            IID_IOLE_CONTROL => Some(-16),
                            IID_IPERSIST_STREAM_INIT => Some(-24),
                            IID_IUNKNOWN | IID_IOLE_OBJECT => Some(-32),
                            _ => None,
                        };
                        if let Some(offset) = offset {
                            let this = call.u64(0) as i64;
                            if s.host
                                .write(output, &(this + offset).to_le_bytes())
                                .is_err()
                            {
                                call.set_return_u64(E_POINTER);
                            } else {
                                call.set_return_u64(S_OK);
                            }
                        } else {
                            let _ = s.host.write(output, &0u64.to_le_bytes());
                            call.set_return_u64(E_NOINTERFACE);
                        }
                    }
                }
                "BrowserConnectionAddRef" | "BrowserConnectionRelease" => call.set_return_u64(1),
                "BrowserConnectionEnumPoints" => {
                    let output = call.u64(1) as usize;
                    if output == 0 || s.host.write(output, &0u64.to_le_bytes()).is_err() {
                        call.set_return_u64(E_POINTER);
                    } else {
                        call.set_return_u64(0x8000_4001); // E_NOTIMPL
                    }
                }
                "BrowserConnectionFindPoint" => {
                    let output = call.u64(2) as usize;
                    if output == 0 || s.host.write(output, &0u64.to_le_bytes()).is_err() {
                        call.set_return_u64(E_POINTER);
                    } else {
                        call.set_return_u64(0x8004_0200); // CONNECT_E_NOCONNECTION
                    }
                }
                "BrowserWebQueryInterface" => {
                    let (iid_ptr, output) = (call.u64(1) as usize, call.u64(2) as usize);
                    let mut iid = [0u8; 16];
                    if iid_ptr == 0 || output == 0 || s.host.read(iid_ptr, &mut iid).is_err() {
                        call.set_return_u64(E_POINTER);
                    } else {
                        let offset = match iid {
                            IID_IWEB_BROWSER2 => Some(0),
                            IID_ICONNECTION_POINT_CONTAINER => Some(-8),
                            IID_IDISPATCH => Some(-16),
                            IID_IOLE_CONTROL => Some(-24),
                            IID_IPERSIST_STREAM_INIT => Some(-32),
                            IID_IUNKNOWN | IID_IOLE_OBJECT => Some(-40),
                            _ => None,
                        };
                        if let Some(offset) = offset {
                            let this = call.u64(0) as i64;
                            if s.host
                                .write(output, &(this + offset).to_le_bytes())
                                .is_err()
                            {
                                call.set_return_u64(E_POINTER);
                            } else {
                                call.set_return_u64(S_OK);
                            }
                        } else {
                            let _ = s.host.write(output, &0u64.to_le_bytes());
                            call.set_return_u64(E_NOINTERFACE);
                        }
                    }
                }
                "BrowserWebAddRef" | "BrowserWebRelease" => call.set_return_u64(1),
                "BrowserWebGeneric" | "BrowserWebNavigate" | "BrowserWebNavigate2" => {
                    call.set_return_u64(S_OK)
                }
                "BrowserWebBusy" => {
                    let output = call.u64(1) as usize;
                    if output == 0 || s.host.write(output, &0i16.to_le_bytes()).is_err() {
                        call.set_return_u64(E_POINTER);
                    } else {
                        call.set_return_u64(S_OK);
                    }
                }
                "BrowserWebReadyState" => {
                    let output = call.u64(1) as usize;
                    if output == 0 || s.host.write(output, &4i32.to_le_bytes()).is_err() {
                        call.set_return_u64(E_POINTER);
                    } else {
                        call.set_return_u64(S_OK);
                    }
                }
                "BrowserSetClientSite"
                | "BrowserSetHostNames"
                | "BrowserClose"
                | "BrowserSetMoniker"
                | "BrowserInitFromData"
                | "BrowserDoVerb"
                | "BrowserUpdate"
                | "BrowserIsUpToDate"
                | "BrowserSetExtent"
                | "BrowserUnadvise"
                | "BrowserSetColorScheme" => call.set_return_u64(S_OK),
                "BrowserGetClientSite"
                | "BrowserGetMoniker"
                | "BrowserGetClipboardData"
                | "BrowserEnumVerbs"
                | "BrowserGetUserType"
                | "BrowserEnumAdvise" => {
                    let output_index = match symbol {
                        "BrowserGetMoniker" => 3,
                        "BrowserGetClipboardData" | "BrowserGetUserType" => 2,
                        _ => 1,
                    };
                    let output = call.u64(output_index) as usize;
                    if output == 0 || s.host.write(output, &0u64.to_le_bytes()).is_err() {
                        call.set_return_u64(E_POINTER);
                    } else {
                        call.set_return_u64(0x8000_4001); // E_NOTIMPL
                    }
                }
                "BrowserGetUserClassID" => {
                    let output = call.u64(1) as usize;
                    if output == 0 || s.host.write(output, &CLSID_WEB_BROWSER).is_err() {
                        call.set_return_u64(E_POINTER);
                    } else {
                        call.set_return_u64(S_OK);
                    }
                }
                "BrowserGetExtent" => {
                    let output = call.u64(2) as usize;
                    if output == 0 || s.host.write(output, &[0; 8]).is_err() {
                        call.set_return_u64(E_POINTER);
                    } else {
                        call.set_return_u64(S_OK);
                    }
                }
                "BrowserAdvise" => {
                    let output = call.u64(2) as usize;
                    if output == 0 || s.host.write(output, &1u32.to_le_bytes()).is_err() {
                        call.set_return_u64(E_POINTER);
                    } else {
                        call.set_return_u64(S_OK);
                    }
                }
                "BrowserGetMiscStatus" => {
                    let output = call.u64(2) as usize;
                    if output == 0 || s.host.write(output, &0u32.to_le_bytes()).is_err() {
                        call.set_return_u64(E_POINTER);
                    } else {
                        call.set_return_u64(S_OK);
                    }
                }
                _ => call.set_return_u64(S_OK),
            },
        );
    }

    for (name, argc) in [
        ("CoInitialize", 1),
        ("CoInitializeEx", 2),
        ("OleInitialize", 1),
    ] {
        let check_reserved = name == "CoInitializeEx" || name == "OleInitialize";
        registry.register(
            "COM.APARTMENT.INIT",
            Evidence::Documented,
            DLLS,
            name,
            argc,
            move |call| {
                if check_reserved && call.u64(0) != 0 {
                    call.set_return_u64(E_INVALIDARG);
                } else {
                    call.set_return_u64(S_OK);
                }
            },
        );
    }
    registry.register(
        "COM.APARTMENT.UNINIT",
        Evidence::Documented,
        DLLS,
        "CoUninitialize",
        0,
        |_| {},
    );
    for (name, argc) in [("RegisterDragDrop", 2), ("RevokeDragDrop", 1)] {
        registry.register(
            "COM.DRAGDROP.REGISTER",
            Evidence::Documented,
            DLLS,
            name,
            argc,
            |call| call.set_return_u64(S_OK),
        );
    }

    for name in ["StringFromCLSID", "StringFromIID"] {
        let s = state.clone();
        registry.register(
            "COM.GUID.STRING",
            Evidence::Documented,
            DLLS,
            name,
            2,
            move |call| {
                let (guid_ptr, output_ptr) = (call.u64(0) as usize, call.u64(1) as usize);
                if guid_ptr == 0 || output_ptr == 0 {
                    return call.set_return_u64(E_POINTER);
                }
                let mut guid = [0u8; 16];
                if s.host.read(guid_ptr, &mut guid).is_err() {
                    return call.set_return_u64(E_POINTER);
                }
                let data1 = u32::from_le_bytes(guid[0..4].try_into().unwrap());
                let data2 = u16::from_le_bytes(guid[4..6].try_into().unwrap());
                let data3 = u16::from_le_bytes(guid[6..8].try_into().unwrap());
                let text = format!(
                    "{{{data1:08X}-{data2:04X}-{data3:04X}-{:02X}{:02X}-",
                    guid[8], guid[9]
                );
                let text = format!(
                    "{text}{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}",
                    guid[10], guid[11], guid[12], guid[13], guid[14], guid[15]
                );
                let mut wide: Vec<u16> = text.encode_utf16().collect();
                wide.push(0);
                let Some(bytes) = wide.len().checked_mul(2) else {
                    return call.set_return_u64(E_OUTOFMEMORY);
                };
                let ptr = s
                    .heaps
                    .process_heap()
                    .ok()
                    .and_then(|heap| s.heaps.alloc(heap, bytes, false).ok())
                    .unwrap_or(0);
                if ptr == 0 {
                    return call.set_return_u64(E_OUTOFMEMORY);
                }
                let raw: Vec<u8> = wide.iter().flat_map(|unit| unit.to_le_bytes()).collect();
                if s.host.write(ptr, &raw).is_err()
                    || s.host
                        .write(output_ptr, &(ptr as u64).to_le_bytes())
                        .is_err()
                {
                    if let Ok(heap) = s.heaps.process_heap() {
                        let _ = s.heaps.free(heap, ptr);
                    }
                    return call.set_return_u64(E_POINTER);
                }
                call.set_return_u64(S_OK);
            },
        );
    }

    // CoTaskMem is the allocator WebView2Loader uses for COM-owned
    // buffers. Tequila's guest heap provides the same process lifetime and
    // pointer ownership contract needed by this loader.
    let s = state.clone();
    registry.register(
        "COM.TASKMEM.ALLOCATE",
        Evidence::Documented,
        DLLS,
        "CoTaskMemAlloc",
        1,
        move |call| {
            let size = (call.u64(0) as usize).max(1);
            let ptr = s
                .heaps
                .process_heap()
                .ok()
                .and_then(|heap| s.heaps.alloc(heap, size, false).ok());
            call.set_return_u64(ptr.unwrap_or(0) as u64);
        },
    );
    let s = state.clone();
    registry.register(
        "COM.TASKMEM.REALLOCATE",
        Evidence::Documented,
        DLLS,
        "CoTaskMemRealloc",
        2,
        move |call| {
            let (ptr, size) = (call.u64(0) as usize, call.u64(1) as usize);
            let Ok(heap) = s.heaps.process_heap() else {
                return call.set_return_u64(0);
            };
            if size == 0 {
                if ptr != 0 {
                    let _ = s.heaps.free(heap, ptr);
                }
                return call.set_return_u64(0);
            }
            let result = if ptr == 0 {
                s.heaps.alloc(heap, size, false)
            } else {
                s.heaps.realloc(heap, ptr, size, false, false)
            };
            call.set_return_u64(result.unwrap_or(0) as u64);
        },
    );

    let s = state.clone();
    registry.register(
        "COM.TASKMEM.FREE",
        Evidence::Documented,
        DLLS,
        "CoTaskMemFree",
        1,
        move |call| {
            let ptr = call.u64(0) as usize;
            if ptr != 0 {
                if let Ok(heap) = s.heaps.process_heap() {
                    let _ = s.heaps.free(heap, ptr);
                }
            }
        },
    );
    let s = state.clone();
    registry.register(
        "COM.GUID.CREATE",
        Evidence::Documented,
        DLLS,
        "CoCreateGuid",
        1,
        move |call| {
            let output = call.u64(0) as usize;
            if output == 0 {
                return call.set_return_u64(E_POINTER);
            }
            let time = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos() as u64;
            let sequence = NEXT_GUID.fetch_add(1, Ordering::Relaxed);
            let mut bytes = [0u8; 16];
            bytes[..8].copy_from_slice(&(time ^ sequence.rotate_left(21)).to_le_bytes());
            bytes[8..].copy_from_slice(&(time.rotate_left(17) ^ sequence).to_le_bytes());
            bytes[6] = (bytes[6] & 0x0f) | 0x40;
            bytes[8] = (bytes[8] & 0x3f) | 0x80;
            if s.host.write(output, &bytes).is_err() {
                return call.set_return_u64(E_POINTER);
            }
            call.set_return_u64(S_OK);
        },
    );

    let s = state.clone();
    registry.register(
        "COM.CLASS.ACTIVATE",
        Evidence::Documented,
        DLLS,
        "CoCreateInstance",
        5,
        move |call| {
            let output = call.u64(4) as usize;
            if output == 0 {
                return call.set_return_u64(E_POINTER);
            }
            let mut clsid = [0u8; 16];
            if s.host.read(call.u64(0) as usize, &mut clsid).is_err() {
                return call.set_return_u64(E_POINTER);
            }
            let mut request_iid = [0u8; 16];
            let _ = s.host.read(call.u64(3) as usize, &mut request_iid);
            if s.host.write(output, &0u64.to_le_bytes()).is_err() {
                return call.set_return_u64(E_POINTER);
            }
            if clsid == CLSID_NETWORK_LIST_MANAGER {
                let Some((manager, network)) = allocate_network_list_manager(&s) else {
                    return call.set_return_u64(E_OUTOFMEMORY);
                };
                let _ = s.host.write(manager + 8, &(network as u64).to_le_bytes());
                if s.host
                    .write(output, &(manager as u64).to_le_bytes())
                    .is_err()
                {
                    return call.set_return_u64(E_POINTER);
                }
                return call.set_return_u64(S_OK);
            }
            if clsid == CLSID_SPELL_CHECKER_FACTORY {
                let mut iid = [0u8; 16];
                if s.host.read(call.u64(3) as usize, &mut iid).is_err() {
                    return call.set_return_u64(E_POINTER);
                }
                if iid != IID_SPELL_CHECKER_FACTORY {
                    return call.set_return_u64(u64::from(REGDB_E_CLASSNOTREG));
                }
                let Some(factory) = allocate_spell_checker_factory(&s) else {
                    return call.set_return_u64(E_OUTOFMEMORY);
                };
                if s.host
                    .write(output, &(factory as u64).to_le_bytes())
                    .is_err()
                {
                    return call.set_return_u64(E_POINTER);
                }
                return call.set_return_u64(S_OK);
            }
            if clsid == CLSID_WEB_BROWSER {
                let mut iid = [0u8; 16];
                if s.host.read(call.u64(3) as usize, &mut iid).is_err() {
                    return call.set_return_u64(E_POINTER);
                }
                if iid != IID_IUNKNOWN && iid != IID_IOLE_OBJECT && iid != IID_IWEB_BROWSER2 {
                    return call.set_return_u64(E_NOINTERFACE);
                }
                let Some(browser) = allocate_browser_ole_object(&s) else {
                    return call.set_return_u64(E_OUTOFMEMORY);
                };
                let interface = if iid == IID_IWEB_BROWSER2 {
                    browser + 40
                } else {
                    browser
                };
                if s.host
                    .write(output, &(interface as u64).to_le_bytes())
                    .is_err()
                {
                    return call.set_return_u64(E_POINTER);
                }
                return call.set_return_u64(S_OK);
            }
            call.set_return_u64(u64::from(REGDB_E_CLASSNOTREG));
        },
    );
    registry.register(
        "COM.APARTMENT.UNINIT",
        Evidence::Documented,
        DLLS,
        "OleUninitialize",
        0,
        |_| {},
    );

    let s = state.clone();
    registry.register(
        "COM.CLASS.ACTIVATE",
        Evidence::Documented,
        DLLS,
        "CoCreateInstanceEx",
        6,
        move |call| {
            let (count, multi_qi) = (call.u64(4) as usize, call.u64(5) as usize);
            if multi_qi == 0 {
                return call.set_return_u64(E_POINTER);
            }
            if count == 0 || count > MAX_MULTI_QI {
                return call.set_return_u64(E_INVALIDARG);
            }
            // MULTI_QI is { IID*, IUnknown*, HRESULT } with 8-byte alignment
            // on Win64. No interface is returned for an unregistered class.
            let Some(byte_count) = count.checked_mul(24) else {
                return call.set_return_u64(E_INVALIDARG);
            };
            let mut results = vec![0u8; byte_count];
            if s.host.read(multi_qi, &mut results).is_err() {
                return call.set_return_u64(E_POINTER);
            }
            for i in 0..count {
                let base = i * 24;
                results[base + 8..base + 16].fill(0);
                results[base + 16..base + 20].copy_from_slice(&REGDB_E_CLASSNOTREG.to_le_bytes());
            }
            if s.host.write(multi_qi, &results).is_err() {
                return call.set_return_u64(E_POINTER);
            }
            call.set_return_u64(u64::from(REGDB_E_CLASSNOTREG));
        },
    );

    for name in ["CoResumeClassObjects", "CoSuspendClassObjects"] {
        registry.register(
            "COM.CLASS.SUSPEND",
            Evidence::Documented,
            DLLS,
            name,
            0,
            |call| call.set_return_u64(S_OK),
        );
    }
    registry.register(
        "COM.SERVER.ADDREF",
        Evidence::Documented,
        DLLS,
        "CoAddRefServerProcess",
        0,
        |call| call.set_return_u64(1),
    );
    registry.register(
        "COM.SERVER.RELEASE",
        Evidence::Documented,
        DLLS,
        "CoReleaseServerProcess",
        0,
        |call| call.set_return_u64(0),
    );
}
