//! Basic COM apartment and activation behaviors.
//!
//! These keep applications which probe optional COM classes on their
//! documented failure path. Tequila does not register classes it cannot
//! provide.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use tequila_host::{Host, HostMemory};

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
// CLSID_FileOpenDialog and IID_IFileOpenDialog from the Windows SDK.
const CLSID_FILE_OPEN_DIALOG: [u8; 16] = [
    0x9c, 0x5a, 0x1c, 0xdc, 0x8a, 0xe8, 0xde, 0x4d, 0xa5, 0xa1, 0x60, 0xf8, 0x2a, 0x20, 0xae, 0xf7,
];
const IID_I_FILE_OPEN_DIALOG: [u8; 16] = [
    0x88, 0x72, 0x7c, 0xd5, 0xad, 0xd4, 0x68, 0x47, 0xbe, 0x02, 0x9d, 0x96, 0x95, 0x32, 0xd9, 0x60,
];
const IID_I_FILE_DIALOG: [u8; 16] = [
    0x84, 0x7f, 0xf8, 0x42, 0x09, 0x3f, 0x4d, 0x4b, 0x85, 0x0e, 0x0b, 0x5d, 0x4b, 0x35, 0x8b, 0x8e,
];
const IID_I_SHELL_ITEM: [u8; 16] = [
    0x1e, 0x6d, 0x82, 0x43, 0x18, 0xe7, 0xee, 0x42, 0xbc, 0x55, 0xa1, 0xe2, 0x61, 0xc3, 0x7b, 0xfe,
];

fn browser_set_client_site<H: HostMemory>(host: &H, this: usize, site: u64) -> u64 {
    let Some(slot) = this.checked_add(48) else {
        return E_POINTER;
    };
    if host.write(slot, &site.to_le_bytes()).is_err() {
        E_POINTER
    } else {
        S_OK
    }
}

fn browser_get_client_site<H: HostMemory>(host: &H, this: usize, output: usize) -> u64 {
    let (Some(slot), true) = (this.checked_add(48), output != 0) else {
        return E_POINTER;
    };
    let mut site = [0u8; 8];
    if host.read(slot, &mut site).is_err() || host.write(output, &site).is_err() {
        E_POINTER
    } else {
        S_OK
    }
}

#[derive(Default, Clone)]
struct FileOpenDialogState {
    title: Option<String>,
    filters: Vec<tequila_host::FileDialogFilter>,
    filter_index: u32,
    options: u32,
    selected: Option<String>,
    default_folder: Option<String>,
    folder: Option<String>,
}

fn allocate_file_open_dialog<H: Host + Sync>(
    state: &ProcessState<'_, H>,
    dialogs: &Mutex<std::collections::HashMap<usize, FileOpenDialogState>>,
) -> Option<usize> {
    // IUnknown + IFileDialog + IFileOpenDialog vtable (29 slots).
    let names = [
        "FileDialogQueryInterface",
        "FileDialogAddRef",
        "FileDialogRelease",
        "FileDialogShow",
        "FileDialogSetFileTypes",
        "FileDialogSetFileTypeIndex",
        "FileDialogGetFileTypeIndex",
        "FileDialogAdvise",
        "FileDialogUnadvise",
        "FileDialogSetOptions",
        "FileDialogGetOptions",
        "FileDialogSetDefaultFolder",
        "FileDialogSetFolder",
        "FileDialogGetFolder",
        "FileDialogGetCurrentSelection",
        "FileDialogSetFileName",
        "FileDialogGetFileName",
        "FileDialogSetTitle",
        "FileDialogSetOkButtonLabel",
        "FileDialogSetFileNameLabel",
        "FileDialogGetResult",
        "FileDialogAddPlace",
        "FileDialogSetDefaultExtension",
        "FileDialogClose",
        "FileDialogSetClientGuid",
        "FileDialogClearClientData",
        "FileDialogSetFilter",
        "FileDialogGetResults",
        "FileDialogGetSelectedItems",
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
    let object = state.heaps.alloc(heap, 16, true).ok()?;
    let vtable = state.heaps.alloc(heap, methods.len() * 8, true).ok()?;
    let table: Vec<u8> = methods.iter().flat_map(|p| p.to_le_bytes()).collect();
    if state.host.write(vtable, &table).is_err()
        || state
            .host
            .write(object, &(vtable as u64).to_le_bytes())
            .is_err()
        || state.host.write(object + 8, &1u64.to_le_bytes()).is_err()
    {
        return None;
    }
    dialogs
        .lock()
        .ok()?
        .insert(object, FileOpenDialogState::default());
    Some(object)
}

fn allocate_shell_item<H: Host + Sync>(state: &ProcessState<'_, H>, path: &str) -> Option<usize> {
    let names = [
        "ShellItemQueryInterface",
        "ShellItemAddRef",
        "ShellItemRelease",
        "FileDialogSetFolder",
        "ShellItemGetParent",
        "ShellItemGetDisplayName",
        "ShellItemGetAttributes",
        "ShellItemGetParent",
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
    let object = state.heaps.alloc(heap, 16, true).ok()?;
    let vtable = state.heaps.alloc(heap, methods.len() * 8, true).ok()?;
    let wide: Vec<u8> = path
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .chain([0, 0])
        .collect();
    let path_ptr = state.heaps.alloc(heap, wide.len(), false).ok()?;
    let table: Vec<u8> = methods.iter().flat_map(|p| p.to_le_bytes()).collect();
    if state.host.write(vtable, &table).is_err()
        || state
            .host
            .write(object, &(vtable as u64).to_le_bytes())
            .is_err()
        || state
            .host
            .write(object + 8, &(path_ptr as u64).to_le_bytes())
            .is_err()
        || state.host.write(path_ptr, &wide).is_err()
    {
        return None;
    }
    Some(object)
}

fn is_drive_root(path: &str) -> bool {
    let path = path.trim_end_matches(['\\', '/']);
    path.len() == 2 && path.as_bytes()[1] == b':'
}

fn resolve_dialog_folder<H: Host + Sync>(
    state: &ProcessState<'_, H>,
    folder: Option<&str>,
) -> Option<std::path::PathBuf> {
    let cwd = state.cwd.lock().expect("cwd mutex").clone();
    let resolve_windows_path = |name: &str| {
        let tequila_fs::Parsed::Path(path) = tequila_fs::parse(name, &cwd).ok()? else {
            return None;
        };
        let resolved = tequila_fs::resolve(&state.namespace, state.host, &path).ok()?;
        (resolved.existing == Some(tequila_host::EntryKind::Directory)).then_some(resolved.host)
    };

    if folder.is_none_or(is_drive_root) {
        let genealogy = state
            .env_get("USERPROFILE")
            .and_then(|profile| resolve_windows_path(&format!("{profile}\\Documents\\Genealogy")))
            .or_else(|| {
                let users = state.namespace.drive_root('C')?.join("users");
                state
                    .host
                    .list_dir(&users)
                    .ok()?
                    .into_iter()
                    .filter(|name| !name.eq_ignore_ascii_case("Public"))
                    .find_map(|name| {
                        resolve_windows_path(&format!("C:\\users\\{name}\\Documents\\Genealogy"))
                    })
            });
        if genealogy.is_some() {
            return genealogy;
        }
    }

    folder.and_then(resolve_windows_path)
}
const IID_IUNKNOWN: [u8; 16] = [
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46,
];
const IID_IOLE_OBJECT: [u8; 16] = [
    0x12, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46,
];
const IID_IOLE_IN_PLACE_OBJECT: [u8; 16] = [
    0x13, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46,
];
const IID_IOLE_WINDOW: [u8; 16] = [
    0x14, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46,
];
const IID_IOLE_IN_PLACE_SITE: [u8; 16] = [
    0x19, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46,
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
const IID_ICONNECTION_POINT: [u8; 16] = [
    0x86, 0xb2, 0x96, 0xb1, 0xb4, 0xba, 0x1a, 0x10, 0xb6, 0x9c, 0x00, 0xaa, 0x00, 0x34, 0x1d, 0x07,
];
const IID_IWEB_BROWSER2: [u8; 16] = [
    0x61, 0x16, 0x0c, 0xd3, 0xaf, 0xcd, 0xd0, 0x11, 0x8a, 0x3e, 0x00, 0xc0, 0x4f, 0xc9, 0xe2, 0x6e,
];
// DWebBrowserEvents2, the connection point used by the embedded WebBrowser control.
const DIID_DWEB_BROWSER_EVENTS2: [u8; 16] = [
    0xa0, 0x15, 0xa7, 0x34, 0x87, 0x65, 0xd0, 0x11, 0x92, 0x4a, 0x00, 0x20, 0xaf, 0xc7, 0xac, 0x4d,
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
    let connection_point_names = [
        "BrowserEventPointQueryInterface",
        "BrowserEventPointAddRef",
        "BrowserEventPointRelease",
        "BrowserEventPointGetConnectionInterface",
        "BrowserEventPointGetContainer",
        "BrowserEventPointAdvise",
        "BrowserEventPointUnadvise",
        "BrowserEventPointEnumConnections",
    ];
    let in_place_names = [
        "BrowserInPlaceQueryInterface",
        "BrowserInPlaceAddRef",
        "BrowserInPlaceRelease",
        "BrowserInPlaceGetWindow",
        "BrowserInPlaceContextSensitiveHelp",
        "BrowserInPlaceDeactivate",
        "BrowserInPlaceUIDeactivate",
        "BrowserInPlaceSetObjectRects",
        "BrowserInPlaceReactivateAndUndo",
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
    // IWebBrowser2's full inherited vtable offsets (including IDispatch).
    // In particular Navigate2 is slot 52 and ReadyState is slot 56; slot 49
    // is put_MenuBar and slot 32 is Quit.
    web_names[31] = "BrowserWebBusy";
    web_names[40] = "BrowserWebGetVisible";
    web_names[41] = "BrowserWebSetVisible";
    web_names[52] = "BrowserWebNavigate2";
    web_names[56] = "BrowserWebReadyState";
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
    let connection_point_methods = resolve(&connection_point_names);
    let in_place_methods = resolve(&in_place_names);
    let web_methods = resolve(&web_names);
    if ole_methods.contains(&0)
        || persist_methods.contains(&0)
        || control_methods.contains(&0)
        || dispatch_methods.contains(&0)
        || connection_methods.contains(&0)
        || connection_point_methods.contains(&0)
        || in_place_methods.contains(&0)
        || web_methods.contains(&0)
    {
        return None;
    }
    let heap = state.heaps.process_heap().ok()?;
    // Keep the IOleClientSite assigned by the host after the six interface
    // pointers. IOleObject::GetClientSite must report S_OK and a null site
    // before one has been assigned; E_NOTIMPL makes Delphi's OLE host treat
    // control activation as failed.
    let object = state.heaps.alloc(heap, 128, true).ok()?;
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
    let connection_point_vtable = state
        .heaps
        .alloc(heap, connection_point_methods.len() * 8, true)
        .ok()?;
    let in_place_vtable = state
        .heaps
        .alloc(heap, in_place_methods.len() * 8, true)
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
    let connection_point_table: Vec<u8> = connection_point_methods
        .iter()
        .flat_map(|p| p.to_le_bytes())
        .collect();
    let in_place_table: Vec<u8> = in_place_methods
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
        || state
            .host
            .write(connection_point_vtable, &connection_point_table)
            .is_err()
        || state.host.write(in_place_vtable, &in_place_table).is_err()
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
        || state
            .host
            .write(object + 56, &(connection_point_vtable as u64).to_le_bytes())
            .is_err()
        || state
            .host
            .write(object + 72, &(in_place_vtable as u64).to_le_bytes())
            .is_err()
    {
        return None;
    }
    Some(object)
}

/// Calls one method on a guest COM interface while we're already inside a
/// guest import callback. This is the normal OLE pattern: the object calls
/// back into the host's IOleInPlaceSite while handling IOleObject::DoVerb.
fn call_com_method<H: Host + Sync>(
    state: &ProcessState<'_, H>,
    interface: usize,
    method: usize,
    args: &[u64],
) -> Option<u64> {
    if interface == 0 {
        return None;
    }
    let mut vtable = [0u8; 8];
    state.host.read(interface, &mut vtable).ok()?;
    let vtable = u64::from_le_bytes(vtable) as usize;
    let method_address = vtable.checked_add(method.checked_mul(8)?)?;
    let mut function = [0u8; 8];
    state.host.read(method_address, &mut function).ok()?;
    let function = u64::from_le_bytes(function);
    let mut call_args = Vec::with_capacity(args.len() + 1);
    call_args.push(interface as u64);
    call_args.extend_from_slice(args);
    super::window::call_guest(function, &call_args).ok()
}

/// Cached gate for the COM class-activation diagnostics
/// (`TEQUILA_COM_TRACE`). These `CoCreateInstance`/`CoCreateInstanceEx`
/// activation lines were previously printed unconditionally, adding stderr
/// noise to every launch; they stay silent now unless the switch is set.
fn com_trace<H: Host + Sync>(state: &ProcessState<'_, H>) -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| {
        std::env::var_os("TEQUILA_COM_TRACE").is_some()
            || state.env_get("TEQUILA_COM_TRACE").is_some_and(|value| {
                !matches!(
                    value.trim().to_ascii_lowercase().as_str(),
                    "" | "0" | "false" | "off"
                )
            })
    })
}

pub(super) fn register<'h, H: Host + Sync>(
    registry: &mut Registry<'h>,
    state: &Arc<ProcessState<'h, H>>,
) {
    let dialog_states = Arc::new(Mutex::new(std::collections::HashMap::<
        usize,
        FileOpenDialogState,
    >::new()));
    let s = state.clone();
    registry.register(
        "COM.SHELL.ITEM.CREATE",
        Evidence::Inferred,
        &["shell32.dll"],
        "SHCreateItemFromParsingName",
        4,
        move |call| {
            let (path_ptr, iid_ptr, out) = (
                call.u64(0) as usize,
                call.u64(2) as usize,
                call.u64(3) as usize,
            );
            if path_ptr == 0 || iid_ptr == 0 || out == 0 {
                call.set_return_u64(E_POINTER);
                return;
            }
            let Ok(path) = super::guest::read_wide(s.host, path_ptr, 32768) else {
                call.set_return_u64(E_INVALIDARG);
                return;
            };
            let mut iid = [0u8; 16];
            if s.host.read(iid_ptr, &mut iid).is_err() {
                call.set_return_u64(E_POINTER);
                return;
            }
            if iid != IID_I_SHELL_ITEM {
                let _ = s.host.write(out, &0u64.to_le_bytes());
                call.set_return_u64(E_NOINTERFACE);
                return;
            }
            let Some(item) = allocate_shell_item(&s, &path) else {
                call.set_return_u64(E_OUTOFMEMORY);
                return;
            };
            if s.host.write(out, &(item as u64).to_le_bytes()).is_err() {
                call.set_return_u64(E_POINTER);
            } else {
                call.set_return_u64(S_OK);
            }
        },
    );
    for (symbol, argc) in [
        ("FileDialogQueryInterface", 3),
        ("FileDialogAddRef", 1),
        ("FileDialogRelease", 1),
        ("FileDialogShow", 2),
        ("FileDialogSetFileTypes", 3),
        ("FileDialogSetFileTypeIndex", 2),
        ("FileDialogGetFileTypeIndex", 2),
        ("FileDialogAdvise", 3),
        ("FileDialogUnadvise", 2),
        ("FileDialogSetOptions", 2),
        ("FileDialogGetOptions", 2),
        ("FileDialogSetDefaultFolder", 2),
        ("FileDialogSetFolder", 2),
        ("FileDialogGetFolder", 2),
        ("FileDialogGetCurrentSelection", 2),
        ("FileDialogSetFileName", 2),
        ("FileDialogGetFileName", 2),
        ("FileDialogSetTitle", 2),
        ("FileDialogSetOkButtonLabel", 2),
        ("FileDialogSetFileNameLabel", 2),
        ("FileDialogGetResult", 2),
        ("FileDialogAddPlace", 3),
        ("FileDialogSetDefaultExtension", 2),
        ("FileDialogClose", 2),
        ("FileDialogSetClientGuid", 2),
        ("FileDialogClearClientData", 1),
        ("FileDialogSetFilter", 2),
        ("FileDialogGetResults", 2),
        ("FileDialogGetSelectedItems", 2),
        ("ShellItemQueryInterface", 3),
        ("ShellItemAddRef", 1),
        ("ShellItemRelease", 1),
        ("ShellItemGetDisplayName", 3),
        ("ShellItemGetParent", 2),
        ("ShellItemGetAttributes", 3),
    ] {
        let s = state.clone();
        let dialogs = dialog_states.clone();
        registry.register(
            "COM.FILE.OPEN.DIALOG",
            Evidence::Inferred,
            DLLS,
            symbol,
            argc,
            move |call| {
                let this = call.u64(0) as usize;
                let mut result = S_OK;
                match symbol {
                    "FileDialogQueryInterface" | "ShellItemQueryInterface" => {
                        let (iid_ptr, out) = (call.u64(1) as usize, call.u64(2) as usize);
                        let mut iid = [0u8; 16];
                        if out == 0 || iid_ptr == 0 || s.host.read(iid_ptr, &mut iid).is_err() {
                            result = E_POINTER;
                        } else if iid == IID_IUNKNOWN
                            || iid == IID_I_FILE_DIALOG
                            || iid == IID_I_FILE_OPEN_DIALOG
                            || iid == IID_I_SHELL_ITEM
                        {
                            let _ = s.host.write(out, &(this as u64).to_le_bytes());
                        } else {
                            let _ = s.host.write(out, &0u64.to_le_bytes());
                            result = E_NOINTERFACE;
                        }
                    }
                    "FileDialogAddRef" | "ShellItemAddRef" => call.set_return_u64(1),
                    "FileDialogRelease" | "ShellItemRelease" => call.set_return_u64(1),
                    "FileDialogSetTitle" => {
                        let value =
                            super::guest::read_wide(s.host, call.u64(1) as usize, 4096).ok();
                        if let Ok(mut map) = dialogs.lock() {
                            map.entry(this).or_default().title = value;
                        }
                    }
                    "FileDialogSetFileTypes" => {
                        let (count, ptr) = (call.u64(1) as usize, call.u64(2) as usize);
                        if count > 128 || (count > 0 && ptr == 0) {
                            result = E_INVALIDARG;
                        } else {
                            let mut filters = Vec::new();
                            for i in 0..count {
                                let mut pair = [0u8; 16];
                                if s.host.read(ptr + i * 16, &mut pair).is_err() {
                                    result = E_POINTER;
                                    break;
                                }
                                let name_ptr =
                                    u64::from_le_bytes(pair[..8].try_into().unwrap()) as usize;
                                let spec_ptr =
                                    u64::from_le_bytes(pair[8..].try_into().unwrap()) as usize;
                                let Ok(name) = super::guest::read_wide(s.host, name_ptr, 1024)
                                else {
                                    result = E_INVALIDARG;
                                    break;
                                };
                                let Ok(spec) = super::guest::read_wide(s.host, spec_ptr, 4096)
                                else {
                                    result = E_INVALIDARG;
                                    break;
                                };
                                filters.push(tequila_host::FileDialogFilter {
                                    name,
                                    patterns: spec
                                        .split(';')
                                        .map(|p| p.trim().to_string())
                                        .filter(|p| !p.is_empty())
                                        .collect(),
                                });
                            }
                            if result == S_OK {
                                if let Ok(mut map) = dialogs.lock() {
                                    map.entry(this).or_default().filters = filters;
                                }
                            }
                        }
                    }
                    "FileDialogSetFileTypeIndex" => {
                        if let Ok(mut map) = dialogs.lock() {
                            map.entry(this).or_default().filter_index = call.u64(1) as u32;
                        }
                    }
                    "FileDialogGetFileTypeIndex" => {
                        let out = call.u64(1) as usize;
                        let index = dialogs
                            .lock()
                            .ok()
                            .and_then(|m| m.get(&this).map(|d| d.filter_index))
                            .unwrap_or(1);
                        if out == 0 || s.host.write(out, &index.to_le_bytes()).is_err() {
                            result = E_POINTER;
                        }
                    }
                    "FileDialogSetOptions" => {
                        if let Ok(mut map) = dialogs.lock() {
                            map.entry(this).or_default().options = call.u64(1) as u32;
                        }
                    }
                    "FileDialogGetOptions" => {
                        let out = call.u64(1) as usize;
                        let options = dialogs
                            .lock()
                            .ok()
                            .and_then(|m| m.get(&this).map(|d| d.options))
                            .unwrap_or(0);
                        if out == 0 || s.host.write(out, &options.to_le_bytes()).is_err() {
                            result = E_POINTER;
                        }
                    }
                    "FileDialogShow" => {
                        let snapshot = dialogs
                            .lock()
                            .ok()
                            .and_then(|m| m.get(&this).cloned())
                            .unwrap_or_default();
                        // FOS_PICKFOLDERS (0x20) is the only selection mode that differs from open-file.
                        let requested_folder = snapshot
                            .folder
                            .as_deref()
                            .or(snapshot.default_folder.as_deref());
                        let initial_path = resolve_dialog_folder(&s, requested_folder);
                        let request = tequila_host::FileDialogRequest {
                            save: false,
                            filters: snapshot.filters.clone(),
                            filter_index: snapshot.filter_index.max(1),
                            initial_path,
                            initial_name: None,
                            title: snapshot.title.clone(),
                        };
                        let Some(chosen) = s.host.pick_file(&request) else {
                            result = 0x8007_040c;
                            call.set_return_u64(result);
                            return;
                        };
                        let Some(path) = s.namespace.windows_path(&chosen.path) else {
                            result = 0x8007_0007;
                            call.set_return_u64(result);
                            return;
                        };
                        if let Ok(mut map) = dialogs.lock() {
                            map.entry(this).or_default().selected = Some(path);
                        }
                    }
                    "FileDialogGetResult" => {
                        let out = call.u64(1) as usize;
                        let selected = dialogs
                            .lock()
                            .ok()
                            .and_then(|m| m.get(&this).and_then(|d| d.selected.clone()));
                        let Some(path) = selected else {
                            result = 0x8007_0001;
                            if out != 0 {
                                let _ = s.host.write(out, &0u64.to_le_bytes());
                            }
                            call.set_return_u64(result);
                            return;
                        };
                        let Some(item) = allocate_shell_item(&s, &path) else {
                            result = E_OUTOFMEMORY;
                            call.set_return_u64(result);
                            return;
                        };
                        if out == 0 || s.host.write(out, &(item as u64).to_le_bytes()).is_err() {
                            result = E_POINTER;
                        }
                    }
                    "ShellItemGetDisplayName" => {
                        let (out, name_ptr) = (
                            call.u64(2) as usize,
                            s.host.read(this + 8, &mut [0u8; 8]).ok(),
                        );
                        let name = name_ptr.and_then(|_| {
                            let mut bytes = [0u8; 8];
                            s.host.read(this + 8, &mut bytes).ok()?;
                            super::guest::read_wide(
                                s.host,
                                u64::from_le_bytes(bytes) as usize,
                                32768,
                            )
                            .ok()
                        });
                        if out == 0 {
                            result = E_POINTER;
                        } else if let Some(name) = name {
                            let heap = s.heaps.process_heap();
                            let bytes: Vec<u8> = name
                                .encode_utf16()
                                .flat_map(u16::to_le_bytes)
                                .chain([0, 0])
                                .collect();
                            if let Ok(heap) = heap {
                                if let Ok(ptr) = s.heaps.alloc(heap, bytes.len(), false) {
                                    if s.host.write(ptr, &bytes).is_ok() {
                                        let _ = s.host.write(out, &(ptr as u64).to_le_bytes());
                                    } else {
                                        result = E_POINTER;
                                    }
                                } else {
                                    result = E_OUTOFMEMORY;
                                }
                            } else {
                                result = E_OUTOFMEMORY;
                            }
                        } else {
                            result = E_POINTER;
                        }
                    }
                    "FileDialogGetFolder"
                    | "FileDialogGetCurrentSelection"
                    | "FileDialogGetFileName"
                    | "FileDialogGetResults"
                    | "FileDialogGetSelectedItems" => {
                        let out = call.u64(1) as usize;
                        if out == 0 || s.host.write(out, &0u64.to_le_bytes()).is_err() {
                            result = E_POINTER;
                        } else {
                            result = 0x8007_0001;
                        }
                    }
                    "FileDialogAdvise" => {
                        let out = call.u64(2) as usize;
                        if out != 0 {
                            let _ = s.host.write(out, &0u32.to_le_bytes());
                        }
                    }
                    "FileDialogClose" => result = call.u64(1) as u32 as u64,
                    "FileDialogSetDefaultFolder" | "FileDialogSetFolder" => {
                        let item = call.u64(1) as usize;
                        let path = if item == 0 {
                            None
                        } else {
                            let mut bytes = [0u8; 8];
                            s.host.read(item + 8, &mut bytes).ok().and_then(|_| {
                                super::guest::read_wide(
                                    s.host,
                                    u64::from_le_bytes(bytes) as usize,
                                    32768,
                                )
                                .ok()
                            })
                        };
                        if let Some(path) = path {
                            if let Ok(mut map) = dialogs.lock() {
                                let dialog = map.entry(this).or_default();
                                if symbol == "FileDialogSetFolder" {
                                    dialog.folder = Some(path);
                                } else {
                                    dialog.default_folder = Some(path);
                                }
                            }
                        } else {
                            result = E_INVALIDARG;
                        }
                    }
                    "FileDialogSetFileName"
                    | "FileDialogSetOkButtonLabel"
                    | "FileDialogSetFileNameLabel"
                    | "FileDialogAddPlace"
                    | "FileDialogSetDefaultExtension"
                    | "FileDialogUnadvise"
                    | "FileDialogSetClientGuid"
                    | "FileDialogClearClientData"
                    | "FileDialogSetFilter"
                    | "FileDialogGetParent"
                    | "ShellItemGetParent"
                    | "ShellItemGetAttributes" => result = 0x8000_4001,
                    _ => result = S_OK,
                }
                call.set_return_u64(u64::from(result));
            },
        );
    }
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
        ("BrowserEventPointQueryInterface", 3),
        ("BrowserEventPointAddRef", 1),
        ("BrowserEventPointRelease", 1),
        ("BrowserEventPointGetConnectionInterface", 2),
        ("BrowserEventPointGetContainer", 2),
        ("BrowserEventPointAdvise", 3),
        ("BrowserEventPointUnadvise", 2),
        ("BrowserEventPointEnumConnections", 2),
        ("BrowserInPlaceQueryInterface", 3),
        ("BrowserInPlaceAddRef", 1),
        ("BrowserInPlaceRelease", 1),
        ("BrowserInPlaceGetWindow", 2),
        ("BrowserInPlaceContextSensitiveHelp", 2),
        ("BrowserInPlaceDeactivate", 1),
        ("BrowserInPlaceUIDeactivate", 1),
        ("BrowserInPlaceSetObjectRects", 3),
        ("BrowserInPlaceReactivateAndUndo", 1),
        ("BrowserWebQueryInterface", 3),
        ("BrowserWebAddRef", 1),
        ("BrowserWebRelease", 1),
        ("BrowserWebGeneric", 1),
        ("BrowserWebNavigate", 6),
        ("BrowserWebNavigate2", 6),
        ("BrowserWebBusy", 2),
        ("BrowserWebGetVisible", 2),
        ("BrowserWebSetVisible", 2),
        ("BrowserWebReadyState", 2),
    ] {
        let s = state.clone();
        registry.register(
            "COM.SPELLCHECK.UNAVAILABLE",
            Evidence::Documented,
            DLLS,
            symbol,
            argc,
            move |call| {
                if com_trace(&s) && symbol.starts_with("Browser") {
                    let args: Vec<_> = (0..argc.min(7)).map(|index| call.u64(index)).collect();
                    eprintln!("COM-BROWSER method={symbol} args={args:#x?}");
                    if matches!(
                        symbol,
                        "BrowserQueryInterface"
                            | "BrowserPersistQueryInterface"
                            | "BrowserControlQueryInterface"
                            | "BrowserDispatchQueryInterface"
                            | "BrowserConnectionQueryInterface"
                            | "BrowserEventPointQueryInterface"
                            | "BrowserInPlaceQueryInterface"
                            | "BrowserConnectionFindPoint"
                    ) {
                        let iid_ptr = call.u64(1) as usize;
                        let mut iid = [0u8; 16];
                        if s.host.read(iid_ptr, &mut iid).is_ok() {
                            eprintln!("COM-BROWSER-IID method={symbol} iid={iid:02x?}");
                        }
                    }
                }
                match symbol {
                    "SpellFactoryQueryInterface" => {
                        let output = call.u64(2) as usize;
                        if output == 0 || s.host.write(output, &call.u64(0).to_le_bytes()).is_err()
                        {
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
                        if output == 0 || s.host.write(output, &call.u64(0).to_le_bytes()).is_err()
                        {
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
                        } else if iid == IID_IOLE_IN_PLACE_OBJECT || iid == IID_IOLE_WINDOW {
                            if s.host
                                .write(output, &(call.u64(0) + 72).to_le_bytes())
                                .is_err()
                            {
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
                        } else if iid == IID_IOLE_IN_PLACE_OBJECT || iid == IID_IOLE_WINDOW {
                            if s.host
                                .write(output, &(call.u64(0) + 64).to_le_bytes())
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
                                IID_IOLE_IN_PLACE_OBJECT | IID_IOLE_WINDOW => Some(48),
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
                            || (arg_error != 0
                                && s.host.write(arg_error, &0u32.to_le_bytes()).is_err())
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
                        } else if iid == IID_IOLE_IN_PLACE_OBJECT || iid == IID_IOLE_WINDOW {
                            if s.host
                                .write(output, &(call.u64(0) + 56).to_le_bytes())
                                .is_err()
                            {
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
                                IID_IOLE_IN_PLACE_OBJECT | IID_IOLE_WINDOW => Some(40),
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
                    "BrowserConnectionAddRef" | "BrowserConnectionRelease" => {
                        call.set_return_u64(1)
                    }
                    "BrowserConnectionEnumPoints" => {
                        let output = call.u64(1) as usize;
                        if output == 0 || s.host.write(output, &0u64.to_le_bytes()).is_err() {
                            call.set_return_u64(E_POINTER);
                        } else {
                            call.set_return_u64(0x8000_4001); // E_NOTIMPL
                        }
                    }
                    "BrowserConnectionFindPoint" => {
                        let iid_ptr = call.u64(1) as usize;
                        let output = call.u64(2) as usize;
                        let mut iid = [0u8; 16];
                        if iid_ptr == 0 || output == 0 || s.host.read(iid_ptr, &mut iid).is_err() {
                            call.set_return_u64(E_POINTER);
                        } else if iid == DIID_DWEB_BROWSER_EVENTS2 {
                            if s.host
                                .write(output, &(call.u64(0) + 24).to_le_bytes())
                                .is_err()
                            {
                                call.set_return_u64(E_POINTER);
                            } else {
                                call.set_return_u64(S_OK);
                            }
                        } else {
                            let _ = s.host.write(output, &0u64.to_le_bytes());
                            call.set_return_u64(0x8004_0200); // CONNECT_E_NOCONNECTION
                        }
                    }
                    "BrowserInPlaceQueryInterface" => {
                        let (iid_ptr, output) = (call.u64(1) as usize, call.u64(2) as usize);
                        let mut iid = [0u8; 16];
                        if iid_ptr == 0 || output == 0 || s.host.read(iid_ptr, &mut iid).is_err() {
                            call.set_return_u64(E_POINTER);
                        } else {
                            let object = call.u64(0).wrapping_sub(72);
                            let interface = match iid {
                                IID_IUNKNOWN | IID_IOLE_OBJECT => Some(object),
                                IID_IOLE_IN_PLACE_OBJECT | IID_IOLE_WINDOW => Some(object + 72),
                                IID_IPERSIST_STREAM_INIT => Some(object + 8),
                                IID_IOLE_CONTROL => Some(object + 16),
                                IID_IDISPATCH => Some(object + 24),
                                IID_ICONNECTION_POINT_CONTAINER => Some(object + 32),
                                IID_IWEB_BROWSER2 => Some(object + 40),
                                _ => None,
                            };
                            if let Some(interface) = interface {
                                if s.host.write(output, &interface.to_le_bytes()).is_err() {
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
                    "BrowserInPlaceAddRef" | "BrowserInPlaceRelease" => call.set_return_u64(1),
                    "BrowserInPlaceGetWindow" => {
                        let object = (call.u64(0) as usize).wrapping_sub(72);
                        let output = call.u64(1) as usize;
                        let mut window = [0u8; 8];
                        if output == 0
                            || s.host.read(object + 112, &mut window).is_err()
                            || s.host.write(output, &window).is_err()
                        {
                            call.set_return_u64(E_POINTER);
                        } else {
                            call.set_return_u64(S_OK);
                        }
                    }
                    "BrowserInPlaceUIDeactivate" => {
                        let object = (call.u64(0) as usize).wrapping_sub(72);
                        let mut site = [0u8; 8];
                        if s.host.read(object + 88, &mut site).is_ok() {
                            let site = u64::from_le_bytes(site) as usize;
                            if site != 0 {
                                let _ = call_com_method(&s, site, 10, &[0]); // OnUIDeactivate
                            }
                        }
                        call.set_return_u64(S_OK);
                    }
                    "BrowserInPlaceDeactivate" => {
                        let object = (call.u64(0) as usize).wrapping_sub(72);
                        let mut site = [0u8; 8];
                        if s.host.read(object + 88, &mut site).is_ok() {
                            let site = u64::from_le_bytes(site) as usize;
                            if site != 0 {
                                let _ = call_com_method(&s, site, 11, &[]); // OnInPlaceDeactivate
                            }
                        }
                        call.set_return_u64(S_OK);
                    }
                    "BrowserInPlaceContextSensitiveHelp" | "BrowserInPlaceSetObjectRects" => {
                        call.set_return_u64(S_OK)
                    }
                    "BrowserInPlaceReactivateAndUndo" => call.set_return_u64(0x8000_4001), // E_NOTIMPL
                    "BrowserEventPointQueryInterface" => {
                        let (iid_ptr, output) = (call.u64(1) as usize, call.u64(2) as usize);
                        let mut iid = [0u8; 16];
                        if iid_ptr == 0 || output == 0 || s.host.read(iid_ptr, &mut iid).is_err() {
                            call.set_return_u64(E_POINTER);
                        } else if iid == IID_ICONNECTION_POINT || iid == IID_IUNKNOWN {
                            if s.host.write(output, &call.u64(0).to_le_bytes()).is_err() {
                                call.set_return_u64(E_POINTER);
                            } else {
                                call.set_return_u64(S_OK);
                            }
                        } else {
                            let _ = s.host.write(output, &0u64.to_le_bytes());
                            call.set_return_u64(E_NOINTERFACE);
                        }
                    }
                    "BrowserEventPointAddRef" | "BrowserEventPointRelease" => {
                        call.set_return_u64(1)
                    }
                    "BrowserEventPointGetConnectionInterface" => {
                        let output = call.u64(1) as usize;
                        if output == 0 || s.host.write(output, &DIID_DWEB_BROWSER_EVENTS2).is_err()
                        {
                            call.set_return_u64(E_POINTER);
                        } else {
                            call.set_return_u64(S_OK);
                        }
                    }
                    "BrowserEventPointGetContainer" => {
                        let output = call.u64(1) as usize;
                        let container = call.u64(0).wrapping_sub(24);
                        if output == 0 || s.host.write(output, &container.to_le_bytes()).is_err() {
                            call.set_return_u64(E_POINTER);
                        } else {
                            call.set_return_u64(S_OK);
                        }
                    }
                    "BrowserEventPointAdvise" => {
                        let (sink, cookie) = (call.u64(1), call.u64(2) as usize);
                        if sink == 0
                            || cookie == 0
                            || s.host.write(cookie, &1u32.to_le_bytes()).is_err()
                        {
                            call.set_return_u64(E_POINTER);
                        } else {
                            call.set_return_u64(S_OK);
                        }
                    }
                    "BrowserEventPointUnadvise" => call.set_return_u64(S_OK),
                    "BrowserEventPointEnumConnections" => {
                        let output = call.u64(1) as usize;
                        if output == 0 || s.host.write(output, &0u64.to_le_bytes()).is_err() {
                            call.set_return_u64(E_POINTER);
                        } else {
                            call.set_return_u64(0x8000_4001); // E_NOTIMPL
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
                                IID_IOLE_IN_PLACE_OBJECT | IID_IOLE_WINDOW => Some(32),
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
                    "BrowserWebGetVisible" => {
                        let output = call.u64(1) as usize;
                        let object = (call.u64(0) as usize).wrapping_sub(40);
                        let visible_slot = object + 64;
                        let mut visible = [0u8; 2];
                        if output == 0
                            || s.host.read(visible_slot, &mut visible).is_err()
                            || s.host.write(output, &visible).is_err()
                        {
                            call.set_return_u64(E_POINTER);
                        } else {
                            call.set_return_u64(S_OK);
                        }
                    }
                    "BrowserWebSetVisible" => {
                        let object = (call.u64(0) as usize).wrapping_sub(40);
                        if s.host
                            .write(object + 64, &(call.u64(1) as u16).to_le_bytes())
                            .is_err()
                        {
                            call.set_return_u64(E_POINTER);
                        } else {
                            call.set_return_u64(S_OK);
                        }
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
                    "BrowserSetClientSite" => {
                        let this = call.u64(0) as usize;
                        let site = call.u64(1);
                        call.set_return_u64(browser_set_client_site(s.host, this, site));
                    }
                    "BrowserGetClientSite" => {
                        let this = call.u64(0) as usize;
                        let output = call.u64(1) as usize;
                        call.set_return_u64(browser_get_client_site(s.host, this, output));
                    }
                    "BrowserSetHostNames"
                    | "BrowserClose"
                    | "BrowserSetMoniker"
                    | "BrowserInitFromData"
                    | "BrowserUpdate"
                    | "BrowserIsUpToDate"
                    | "BrowserSetExtent"
                    | "BrowserUnadvise"
                    | "BrowserSetColorScheme" => call.set_return_u64(S_OK),
                    "BrowserDoVerb" => {
                        let this = call.u64(0) as usize;
                        let verb = call.u64(1) as i32;
                        let client_site = call.u64(3) as usize;
                        let parent = call.u64(5);
                        if this == 0 || s.host.write(this + 80, &parent.to_le_bytes()).is_err() {
                            call.set_return_u64(E_POINTER);
                        } else if verb != -4 && verb != -5 {
                            call.set_return_u64(S_OK);
                        } else {
                            let position = call.u64(6) as usize;
                            let mut rect_bytes = [0u8; 16];
                            if position == 0 || s.host.read(position, &mut rect_bytes).is_err() {
                                call.set_return_u64(E_POINTER);
                                return;
                            }
                            let coord = |offset: usize| {
                                i32::from_le_bytes(
                                    rect_bytes[offset..offset + 4].try_into().unwrap(),
                                )
                            };
                            let (left, top, right, bottom) =
                                (coord(0), coord(4), coord(8), coord(12));
                            let rect = tequila_window::Placement {
                                x: left,
                                y: top,
                                width: right.saturating_sub(left).max(1),
                                height: bottom.saturating_sub(top).max(1),
                            };
                            let browser_window = match super::window::create_window_with(
                                &s,
                                super::window::NewWindow {
                                    ex_style: 0,
                                    class: super::window::ClassName::Atom(
                                        super::controls::STATIC_ATOM,
                                    ),
                                    class_ptr: super::controls::STATIC_ATOM as u64,
                                    name: None,
                                    name_ptr: 0,
                                style: tequila_window::metrics::WS_CHILD,
                                    rect,
                                    parent,
                                    menu: 0,
                                    instance: 0,
                                    param: 0,
                                    wide: true,
                                    unicode: Some(true),
                                },
                            ) {
                                Ok(hwnd) => hwnd,
                                Err(_) => {
                                    call.set_return_u64(0x8000_4005); // E_FAIL
                                    return;
                                }
                            };
                            if s.host
                                .write(this + 112, &browser_window.to_le_bytes())
                                .is_err()
                            {
                                call.set_return_u64(E_POINTER);
                                return;
                            }
                        if com_trace(&s) {
                            eprintln!(
                                "COM-BROWSER child-window hwnd={browser_window:#x} parent={parent:#x} rect=({left},{top},{right},{bottom})"
                            );
                        }
                            let result = (|| -> Option<u64> {
                                let heap = s.heaps.process_heap().ok()?;
                                let scratch = s.heaps.alloc(heap, 112, true).ok()?;
                                let result = (|| {
                                    s.host.write(scratch, &IID_IOLE_IN_PLACE_SITE).ok()?;
                                    let hr = call_com_method(
                                        &s,
                                        client_site,
                                        0,
                                        &[scratch as u64, (scratch + 16) as u64],
                                    )?;
                                    if hr != S_OK {
                                        return Some(hr);
                                    }
                                    let mut site_bytes = [0u8; 8];
                                    s.host.read(scratch + 16, &mut site_bytes).ok()?;
                                    let site = u64::from_le_bytes(site_bytes) as usize;
                                    let hr = call_com_method(&s, site, 5, &[])?; // CanInPlaceActivate
                                    if hr != S_OK {
                                        return Some(hr);
                                    }
                                    let hr = call_com_method(&s, site, 6, &[])?; // OnInPlaceActivate
                                    if hr != S_OK {
                                        return Some(hr);
                                    }
                                    s.host.write(scratch + 72, &32u32.to_le_bytes()).ok()?;
                                    let hr = call_com_method(
                                        &s,
                                        site,
                                        8,
                                        &[
                                            (scratch + 24) as u64,
                                            (scratch + 32) as u64,
                                            (scratch + 40) as u64,
                                            (scratch + 56) as u64,
                                            (scratch + 72) as u64,
                                        ],
                                    )?; // GetWindowContext
                                    if hr != S_OK {
                                        return Some(hr);
                                    }
                                    s.host.write(this + 88, &(site as u64).to_le_bytes()).ok()?;
                                    let mut frame_doc = [0u8; 16];
                                    s.host.read(scratch + 24, &mut frame_doc).ok()?;
                                    s.host.write(this + 96, &frame_doc).ok()?;
                                    Some(S_OK)
                                })();
                                let _ = s.heaps.free(heap, scratch);
                                result
                            })()
                            .unwrap_or(0x8000_4005); // E_FAIL
                            if com_trace(&s) {
                                eprintln!(
                                    "COM-BROWSER in-place activation verb={verb} hr={result:#x}"
                                );
                            }
                            call.set_return_u64(result);
                        }
                    }
                    "BrowserGetMoniker"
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
                }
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
            if com_trace(&s) {
                eprintln!(
                    "COM-ACTIVATE api=CoCreateInstance clsid={clsid:02x?} iid={request_iid:02x?} context={:#x} outer={:#x}",
                    call.u64(2),
                    call.u64(1),
                );
            }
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
                if iid != IID_IUNKNOWN
                    && iid != IID_IOLE_OBJECT
                    && iid != IID_IOLE_IN_PLACE_OBJECT
                    && iid != IID_IOLE_WINDOW
                    && iid != IID_IWEB_BROWSER2
                {
                    return call.set_return_u64(E_NOINTERFACE);
                }
                let Some(browser) = allocate_browser_ole_object(&s) else {
                    return call.set_return_u64(E_OUTOFMEMORY);
                };
                let interface = match iid {
                    IID_IWEB_BROWSER2 => browser + 40,
                    IID_IOLE_IN_PLACE_OBJECT | IID_IOLE_WINDOW => browser + 72,
                    _ => browser,
                };
                if s.host
                    .write(output, &(interface as u64).to_le_bytes())
                    .is_err()
                {
                    return call.set_return_u64(E_POINTER);
                }
                return call.set_return_u64(S_OK);
            }
            if clsid == CLSID_FILE_OPEN_DIALOG {
                let mut iid = [0u8; 16];
                if s.host.read(call.u64(3) as usize, &mut iid).is_err() {
                    return call.set_return_u64(E_POINTER);
                }
                if iid != IID_IUNKNOWN && iid != IID_I_FILE_DIALOG && iid != IID_I_FILE_OPEN_DIALOG {
                    return call.set_return_u64(E_NOINTERFACE);
                }
                let Some(dialog) = allocate_file_open_dialog(&s, &dialog_states) else {
                    return call.set_return_u64(E_OUTOFMEMORY);
                };
                if s.host.write(output, &(dialog as u64).to_le_bytes()).is_err() {
                    return call.set_return_u64(E_POINTER);
                }
                if com_trace(&s) {
                    eprintln!("COM-ACTIVATE result=IFileOpenDialog object={dialog:#x}");
                }
                return call.set_return_u64(S_OK);
            }
            if com_trace(&s) {
                eprintln!("COM-ACTIVATE result=REGDB_E_CLASSNOTREG clsid={clsid:02x?}");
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
            let mut clsid = [0u8; 16];
            let _ = s.host.read(call.u64(0) as usize, &mut clsid);
            if com_trace(&s) {
                eprintln!(
                    "COM-ACTIVATE api=CoCreateInstanceEx clsid={clsid:02x?} interfaces={count}"
                );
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

#[cfg(test)]
mod tests {
    use super::*;
    use tequila_host::{HostMemory, Protection};
    use tequila_host_linux::LinuxHostMemory;

    #[test]
    fn browser_client_site_starts_null_and_round_trips() {
        let host = LinuxHostMemory::new();
        let base = host.reserve(0x1000, None).expect("reserve guest memory");
        host.protect(base, 0x1000, Protection::READ_WRITE)
            .expect("make guest memory writable");
        let output = base + 0x100;

        assert_eq!(browser_get_client_site(&host, base, output), S_OK);
        let mut actual = [0xff; 8];
        host.read(output, &mut actual)
            .expect("read null site result");
        assert_eq!(u64::from_le_bytes(actual), 0);

        let site = 0x1234_5678_9abc_def0;
        assert_eq!(browser_set_client_site(&host, base, site), S_OK);
        assert_eq!(browser_get_client_site(&host, base, output), S_OK);
        host.read(output, &mut actual)
            .expect("read assigned site result");
        assert_eq!(u64::from_le_bytes(actual), site);
        assert_eq!(browser_get_client_site(&host, base, 0), E_POINTER);

        unsafe { host.release(base, 0x1000) }.expect("release guest memory");
    }
}
