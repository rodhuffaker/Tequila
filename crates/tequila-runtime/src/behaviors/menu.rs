//! Menu data and classic MENU / extended MENUEX resources.
use super::{
    resource,
    state::ProcessState,
    window::{fail, read_bytes, read_text, write_truncated},
};
use crate::{evidence::Evidence, registry::Registry};
use std::sync::Arc;
use tequila_host::Host;
use tequila_window::{MenuItem, Menus};
pub const MENU_CREATE: &str = "MENU.CREATE";
pub const MENU_DESTROY: &str = "MENU.DESTROY";
pub const MENU_QUERY: &str = "MENU.QUERY";
pub const MENU_ITEM_INSERT: &str = "MENU.ITEM.INSERT";
pub const MENU_ITEM_REMOVE: &str = "MENU.ITEM.REMOVE";
pub const MENU_ITEM_STATE: &str = "MENU.ITEM.STATE";
pub const MENU_LOAD: &str = "MENU.LOAD";
pub const MENU_INFO: &str = "MENU.INFO";
pub const MENU_TRACK: &str = "MENU.TRACK";
const DLLS: &[&str] = &["user32.dll"];
const BAD_MENU: u32 = 1401;
const NOT_FOUND: u32 = 1456;
const POSITION: u32 = 0x400;
const POPUP: u32 = 0x10;
const SEPARATOR: u32 = 0x800;
const MIIM_STATE: u32 = 0x1;
const MIIM_ID: u32 = 0x2;
const MIIM_SUBMENU: u32 = 0x4;
const MIIM_STRING: u32 = 0x40;
const MIIM_CHECKMARKS: u32 = 0x8;
const MIIM_DATA: u32 = 0x20;
const MIIM_BITMAP: u32 = 0x80;
const MIIM_FTYPE: u32 = 0x100;

// Parse before allocating handles, so a malformed tree leaves no partial menus.
struct TemplateItem {
    item: MenuItem,
    children: Option<Vec<TemplateItem>>,
}
fn word(bytes: &[u8], at: &mut usize) -> Result<u16, u32> {
    let value = bytes.get(*at..*at + 2).ok_or(1812u32)?;
    *at += 2;
    Ok(u16::from_le_bytes([value[0], value[1]]))
}
fn parse_items(bytes: &[u8], at: &mut usize, depth: usize) -> Result<Vec<TemplateItem>, u32> {
    if depth > 64 {
        return Err(1812);
    }
    let mut items = Vec::new();
    loop {
        let flags = u32::from(word(bytes, at)?);
        if flags & !(0x80 | POPUP | SEPARATOR | 8 | 3) != 0 {
            return Err(50);
        }
        let command = if flags & POPUP == 0 {
            u32::from(word(bytes, at)?)
        } else {
            0
        };
        let mut text = Vec::new();
        loop {
            let ch = word(bytes, at)?;
            if ch == 0 {
                break;
            }
            text.push(ch);
        }
        let children = if flags & POPUP != 0 {
            Some(parse_items(bytes, at, depth + 1)?)
        } else {
            None
        };
        items.push(TemplateItem {
            item: MenuItem {
                command,
                text: String::from_utf16_lossy(&text),
                separator: flags & SEPARATOR != 0
                    || (command == 0 && text.is_empty() && children.is_none()),
                checked: flags & 8 != 0,
                disabled: flags & 3,
                submenu: None,
                ..Default::default()
            },
            children,
        });
        if flags & 0x80 != 0 {
            return Ok(items);
        }
    }
}
fn parse(bytes: &[u8]) -> Result<Vec<TemplateItem>, u32> {
    let mut at = 0;
    let version = word(bytes, &mut at)?;
    let offset = word(bytes, &mut at)?;
    at += usize::from(offset);
    match version {
        0 => parse_items(bytes, &mut at, 0),
        1 if offset >= 4 && at % 4 == 0 => {
            // The header's help id is present even though help dispatch is not supported.
            let mut help_at = 4;
            dword(bytes, &mut help_at)?;
            parse_extended_items(bytes, &mut at, 0)
        }
        1 => Err(1812),
        _ => Err(50),
    }
}
fn dword(bytes: &[u8], at: &mut usize) -> Result<u32, u32> {
    let low = u32::from(word(bytes, at)?);
    Ok(low | (u32::from(word(bytes, at)?) << 16))
}
fn parse_extended_items(
    bytes: &[u8],
    at: &mut usize,
    depth: usize,
) -> Result<Vec<TemplateItem>, u32> {
    if depth > 64 {
        return Err(1812);
    }
    let mut items = Vec::new();
    loop {
        *at = (*at + 3) & !3;
        let item_type = dword(bytes, at)?;
        let state = dword(bytes, at)?;
        let command = dword(bytes, at)?;
        let flags = word(bytes, at)?;
        if flags & !0x81 != 0 || state & !(3 | 8 | 0x80 | 0x1000) != 0 {
            return Err(50);
        }
        let mut text = Vec::new();
        loop {
            let ch = word(bytes, at)?;
            if ch == 0 {
                break;
            }
            text.push(ch);
        }
        let children = if flags & 1 != 0 {
            *at = (*at + 3) & !3;
            dword(bytes, at)?; // Popup help id: consumed, not dispatched.
            Some(parse_extended_items(bytes, at, depth + 1)?)
        } else {
            None
        };
        items.push(TemplateItem {
            item: MenuItem {
                command,
                text: String::from_utf16_lossy(&text),
                separator: item_type & SEPARATOR != 0,
                checked: state & 8 != 0,
                disabled: state & 3,
                item_type,
                ..Default::default()
            },
            children,
        });
        if flags & 0x80 != 0 {
            return Ok(items);
        }
    }
}
fn materialize(menus: &mut Menus, items: Vec<TemplateItem>) -> u64 {
    let handle = menus.create();
    for (index, mut entry) in items.into_iter().enumerate() {
        entry.item.submenu = entry.children.map(|children| materialize(menus, children));
        assert!(menus.insert(handle, index, entry.item));
    }
    handle
}

/// Loads a class-default RT_MENU resource. Class registration stores the
/// resource name pointer, so resolve it only when a window is created and
/// materialize a private menu tree for that window.
pub(super) fn class_menu<H: Host>(
    state: &ProcessState<'_, H>,
    instance: u64,
    name_ptr: u64,
    wide: bool,
) -> Result<u64, u32> {
    let Some(name) = resource::id(state, wide, name_ptr) else {
        return Err(998);
    };
    menu_resource(state, instance, &name)
}

/// Materializes a private menu tree from the RT_MENU resource `name` of
/// module `instance` (0: the program's own image).
pub(super) fn menu_resource<H: Host>(
    state: &ProcessState<'_, H>,
    instance: u64,
    name: &tequila_pe::ResourceId,
) -> Result<u64, u32> {
    let modules = state.modules.lock().expect("modules mutex");
    let module = if instance == 0 {
        modules.first()
    } else {
        modules.iter().find(|m| m.base == instance)
    }
    .ok_or(126u32)?;
    let data = resource::find(module, &tequila_pe::ResourceId::Id(4), name, 0)?;
    let bytes = read_bytes(
        state,
        module.base + u64::from(data.data_rva),
        data.size as usize,
    )
    .ok_or(998u32)?;
    let items = parse(&bytes)?;
    Ok(materialize(
        &mut state.menus.lock().expect("menus mutex"),
        items,
    ))
}

pub(super) fn register<'h, H: Host + Sync>(
    registry: &mut Registry<'h>,
    state: &Arc<ProcessState<'h, H>>,
) {
    for function in ["CreateMenu", "CreatePopupMenu"] {
        let s = state.clone();
        registry.register(
            MENU_CREATE,
            Evidence::Documented,
            DLLS,
            function,
            0,
            move |call| {
                call.set_return_u64(s.menus.lock().expect("menus mutex").create());
            },
        );
    }
    for function in ["DestroyMenu", "IsMenu", "GetMenuItemCount"] {
        let s = state.clone();
        registry.register(
            if function == "DestroyMenu" {
                MENU_DESTROY
            } else {
                MENU_QUERY
            },
            Evidence::Documented,
            DLLS,
            function,
            1,
            move |call| {
                let mut menus = s.menus.lock().expect("menus mutex");
                let h = call.u64(0);
                if function == "IsMenu" {
                    return call.set_return_u64(u64::from(menus.get(h).is_some()));
                }
                if menus.get(h).is_none() {
                    return fail(
                        &s,
                        call,
                        if function == "GetMenuItemCount" {
                            u32::MAX as u64
                        } else {
                            0
                        },
                        BAD_MENU,
                    );
                }
                call.set_return_u64(if function == "DestroyMenu" {
                    u64::from(menus.destroy(h))
                } else {
                    menus.get(h).unwrap().len() as u64
                });
            },
        );
    }
    for (function, wide, insert) in [
        ("AppendMenuA", false, false),
        ("AppendMenuW", true, false),
        ("InsertMenuA", false, true),
        ("InsertMenuW", true, true),
    ] {
        let s = state.clone();
        registry.register(
            MENU_ITEM_INSERT,
            Evidence::Documented,
            DLLS,
            function,
            if insert { 5 } else { 4 },
            move |call| {
                let offset = usize::from(insert);
                let flags = call.u64(1 + offset) as u32;
                // Bitmap/owner-draw and layout flags need a presentation model.
                if flags & !(POSITION | POPUP | SEPARATOR | 8 | 3) != 0 {
                    return fail(&s, call, 0, 50);
                }
                let id = call.u64(2 + offset);
                let ptr = call.u64(3 + offset);
                let text = if flags & SEPARATOR != 0 || ptr == 0 {
                    String::new()
                } else {
                    let Some(text) = read_text(&s, wide, ptr) else {
                        return fail(&s, call, 0, 998);
                    };
                    text
                };
                let mut menus = s.menus.lock().expect("menus mutex");
                let h = call.u64(0);
                let Some(items) = menus.get(h) else {
                    return fail(&s, call, 0, BAD_MENU);
                };
                let target = if !insert || call.u64(1) as u32 == u32::MAX {
                    Some((h, items.len()))
                } else {
                    menus.locate(h, call.u64(1) as u32, flags & POSITION != 0)
                };
                let Some((h, index)) = target else {
                    return fail(&s, call, 0, NOT_FOUND);
                };
                let item = MenuItem {
                    command: if flags & SEPARATOR != 0 { 0 } else { id as u32 },
                    text,
                    submenu: (flags & POPUP != 0 && flags & SEPARATOR == 0).then_some(id),
                    separator: flags & SEPARATOR != 0,
                    checked: flags & 8 != 0,
                    disabled: flags & 3,
                    ..Default::default()
                };
                if menus.insert(h, index, item) {
                    call.set_return_u64(1);
                } else {
                    fail(&s, call, 0, 87);
                }
            },
        );
    }
    {
        let s = state.clone();
        registry.register(
            MENU_ITEM_INSERT,
            Evidence::Documented,
            DLLS,
            "InsertMenuItemW",
            4,
            move |call| {
                let Some(bytes) = read_bytes(&s, call.u64(3), 80) else {
                    return fail(&s, call, 0, 998);
                };
                let menu = call.u64(0);
                let item_arg = call.u64(1) as u32;
                let by_position = call.u64(2) != 0;
                let mask = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
                let mut menus = s.menus.lock().expect("menus mutex");
                let Some(items) = menus.get(menu) else {
                    return fail(&s, call, 0, BAD_MENU);
                };
                let target = if by_position {
                    (item_arg as usize <= items.len()).then_some((menu, item_arg as usize))
                } else {
                    menus.locate(menu, item_arg, false)
                };
                let Some((owner, index)) = target else {
                    return fail(&s, call, 0, NOT_FOUND);
                };
                let item_type = if mask & MIIM_FTYPE != 0 {
                    u32::from_le_bytes(bytes[8..12].try_into().unwrap())
                } else {
                    0
                };
                let item_state = if mask & MIIM_STATE != 0 {
                    u32::from_le_bytes(bytes[12..16].try_into().unwrap())
                } else {
                    0
                };
                let item_id = if mask & MIIM_ID != 0 {
                    u32::from_le_bytes(bytes[16..20].try_into().unwrap())
                } else {
                    0
                };
                let submenu = if mask & MIIM_SUBMENU != 0 {
                    u64::from_le_bytes(bytes[24..32].try_into().unwrap())
                } else {
                    0
                };
                let item_data = if mask & MIIM_DATA != 0 {
                    u64::from_le_bytes(bytes[48..56].try_into().unwrap())
                } else {
                    0
                };
                let text = if mask & MIIM_STRING != 0 {
                    let ptr = u64::from_le_bytes(bytes[56..64].try_into().unwrap());
                    if ptr == 0 {
                        String::new()
                    } else {
                        let Some(text) = read_text(&s, true, ptr) else {
                            return fail(&s, call, 0, 998);
                        };
                        text
                    }
                } else {
                    String::new()
                };
                let separator = item_type & SEPARATOR != 0;
                let item = MenuItem {
                    command: if separator { 0 } else { item_id },
                    text,
                    submenu: (submenu != 0 && !separator).then_some(submenu),
                    separator,
                    checked: item_state & 8 != 0,
                    disabled: item_state & 3,
                    item_type,
                    item_data,
                    ..Default::default()
                };
                if menus.insert(owner, index, item) {
                    call.set_return_u64(1);
                } else {
                    fail(&s, call, 0, 87);
                }
            },
        );
    }
    for function in ["GetSubMenu", "GetMenuItemID"] {
        let s = state.clone();
        registry.register(
            MENU_QUERY,
            Evidence::Documented,
            DLLS,
            function,
            2,
            move |call| {
                let menus = s.menus.lock().expect("menus mutex");
                let item = menus
                    .get(call.u64(0))
                    .and_then(|items| items.get(call.u64(1) as u32 as usize));
                call.set_return_u64(if function == "GetSubMenu" {
                    item.and_then(|i| i.submenu).unwrap_or(0)
                } else {
                    item.filter(|i| i.submenu.is_none())
                        .map_or(u32::MAX, |i| i.command) as u64
                });
            },
        );
    }
    for function in [
        "RemoveMenu",
        "DeleteMenu",
        "CheckMenuItem",
        "EnableMenuItem",
        "GetMenuState",
    ] {
        let s = state.clone();
        registry.register(
            match function {
                "GetMenuState" => MENU_QUERY,
                "RemoveMenu" | "DeleteMenu" => MENU_ITEM_REMOVE,
                _ => MENU_ITEM_STATE,
            },
            Evidence::Documented,
            DLLS,
            function,
            3,
            move |call| {
                let mut menus = s.menus.lock().expect("menus mutex");
                let flags = call.u64(2) as u32;
                let deleting = function == "RemoveMenu" || function == "DeleteMenu";
                let Some((h, index)) =
                    menus.locate(call.u64(0), call.u64(1) as u32, flags & POSITION != 0)
                else {
                    return fail(
                        &s,
                        call,
                        if deleting { 0 } else { u32::MAX as u64 },
                        if menus.get(call.u64(0)).is_none() {
                            BAD_MENU
                        } else {
                            NOT_FOUND
                        },
                    );
                };
                if deleting {
                    menus.remove(h, index, function == "DeleteMenu");
                    return call.set_return_u64(1);
                }
                let item = menus.get(h).unwrap()[index].clone();
                let result = match function {
                    "CheckMenuItem" => {
                        menus.item_mut(h, index).unwrap().checked = flags & 8 != 0;
                        if item.checked {
                            8
                        } else {
                            0
                        }
                    }
                    "EnableMenuItem" => {
                        menus.item_mut(h, index).unwrap().disabled = flags & 3;
                        item.disabled
                    }
                    _ => {
                        item.disabled
                            | if item.checked { 8 } else { 0 }
                            | if item.separator { SEPARATOR } else { 0 }
                            | item.submenu.map_or(0, |sub| {
                                POPUP | ((menus.get(sub).map_or(0, |v| v.len()) as u32 & 255) << 8)
                            })
                    }
                };
                call.set_return_u64(result.into());
            },
        );
    }
    // BOOL CheckMenuRadioItem(hMenu, first, last, check, flags): among the
    // items from `first` to `last` (command ids, or positions with
    // MF_BYPOSITION), `check` becomes the checked radio item and the rest are
    // unchecked. A radio item is drawn with a bullet rather than a check
    // mark; it is marked MFT_RADIOCHECK so a program can tell.
    {
        let s = state.clone();
        registry.register(
            MENU_ITEM_STATE,
            Evidence::Documented,
            DLLS,
            "CheckMenuRadioItem",
            5,
            move |call| {
                const MFT_RADIOCHECK: u32 = 0x200;
                let mut menus = s.menus.lock().expect("menus mutex");
                let (menu, first, last, check) = (
                    call.u64(0),
                    call.u64(1) as u32,
                    call.u64(2) as u32,
                    call.u64(3) as u32,
                );
                let by_position = call.u64(4) as u32 & POSITION != 0;
                let Some(len) = menus.get(menu).map(<[_]>::len) else {
                    return fail(&s, call, 0, BAD_MENU);
                };
                let mut found = false;
                for index in 0..len {
                    let item = &menus.get(menu).unwrap()[index];
                    let key = if by_position {
                        index as u32
                    } else {
                        item.command
                    };
                    let counted = if by_position {
                        true
                    } else {
                        item.submenu.is_none()
                    };
                    if !counted || key < first || key > last {
                        continue;
                    }
                    let chosen = key == check;
                    found |= chosen;
                    let item = menus.item_mut(menu, index).unwrap();
                    item.checked = chosen;
                    if chosen {
                        item.item_type |= MFT_RADIOCHECK;
                    } else {
                        item.item_type &= !MFT_RADIOCHECK;
                    }
                }
                if found {
                    call.set_return_u64(1);
                } else {
                    fail(&s, call, 0, NOT_FOUND);
                }
            },
        );
    }
    // The classic MENUITEMINFO layout used by the Win64 ABI. Only the
    // fields represented by MenuItem are materialized; bitmap and owner-data
    // fields remain zero.
    for (function, wide, set) in [
        ("GetMenuItemInfoA", false, false),
        ("GetMenuItemInfoW", true, false),
        ("SetMenuItemInfoA", false, true),
        ("SetMenuItemInfoW", true, true),
    ] {
        let s = state.clone();
        registry.register(
            MENU_INFO,
            Evidence::Documented,
            DLLS,
            function,
            4,
            move |call| {
                let Some(mut bytes) = read_bytes(&s, call.u64(3), 80) else {
                    return fail(&s, call, 0, 998);
                };
                let menu = call.u64(0);
                let position = call.u64(1) as u32;
                let by_pos = call.u64(2) != 0;
                let mut menus = s.menus.lock().expect("menus mutex");
                let Some((owner, index)) = menus.locate(menu, position, by_pos) else {
                    return fail(&s, call, 0, NOT_FOUND);
                };
                let Some(item) = menus.get(owner).and_then(|items| items.get(index)).cloned()
                else {
                    return fail(&s, call, 0, NOT_FOUND);
                };
                // MENUITEMINFO places fMask immediately after cbSize; fType
                // follows it at offset 8.
                let mask = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
                if set {
                    let item = menus.item_mut(owner, index).unwrap();
                    if mask & MIIM_STATE != 0 {
                        let state = u32::from_le_bytes(bytes[12..16].try_into().unwrap());
                        item.disabled = state & 3;
                        item.checked = state & 8 != 0;
                    }
                    if mask & MIIM_ID != 0 {
                        item.command = u32::from_le_bytes(bytes[16..20].try_into().unwrap());
                    }
                    if mask & MIIM_SUBMENU != 0 {
                        let h = u64::from_le_bytes(bytes[24..32].try_into().unwrap());
                        item.submenu = (h != 0).then_some(h);
                    }
                    if mask & MIIM_FTYPE != 0 {
                        item.item_type = u32::from_le_bytes(bytes[8..12].try_into().unwrap());
                    }
                    if mask & MIIM_CHECKMARKS != 0 {
                        item.checked_bitmap = u64::from_le_bytes(bytes[32..40].try_into().unwrap());
                        item.unchecked_bitmap =
                            u64::from_le_bytes(bytes[40..48].try_into().unwrap());
                    }
                    if mask & MIIM_DATA != 0 {
                        item.item_data = u64::from_le_bytes(bytes[48..56].try_into().unwrap());
                    }
                    if mask & MIIM_BITMAP != 0 {
                        item.item_bitmap = u64::from_le_bytes(bytes[72..80].try_into().unwrap());
                    }
                    if mask & MIIM_STRING != 0 {
                        let p = u64::from_le_bytes(bytes[56..64].try_into().unwrap());
                        let Some(text) = read_text(&s, wide, p) else {
                            return fail(&s, call, 0, 998);
                        };
                        item.text = text;
                    }
                    return call.set_return_u64(1);
                }
                bytes[12..16].copy_from_slice(
                    &(item.disabled | if item.checked { 8 } else { 0 }).to_le_bytes(),
                );
                bytes[16..20].copy_from_slice(&item.command.to_le_bytes());
                bytes[24..32].copy_from_slice(&item.submenu.unwrap_or(0).to_le_bytes());
                bytes[8..12].copy_from_slice(&item.item_type.to_le_bytes());
                bytes[32..40].copy_from_slice(&item.checked_bitmap.to_le_bytes());
                bytes[40..48].copy_from_slice(&item.unchecked_bitmap.to_le_bytes());
                bytes[48..56].copy_from_slice(&item.item_data.to_le_bytes());
                bytes[72..80].copy_from_slice(&item.item_bitmap.to_le_bytes());
                let p = u64::from_le_bytes(bytes[56..64].try_into().unwrap());
                let n = u32::from_le_bytes(bytes[64..68].try_into().unwrap());
                if mask & MIIM_STRING != 0 && p != 0 {
                    let _ = write_truncated(&s, wide, &item.text, p, n as u64);
                }
                if s.host.write(call.u64(3) as usize, &bytes).is_err() {
                    return fail(&s, call, 0, 998);
                }
                call.set_return_u64(1);
            },
        );
    }
    for (function, wide) in [("GetMenuStringA", false), ("GetMenuStringW", true)] {
        let s = state.clone();
        registry.register(
            MENU_QUERY,
            Evidence::Documented,
            DLLS,
            function,
            5,
            move |call| {
                let menus = s.menus.lock().expect("menus mutex");
                let Some((h, i)) = menus.locate(
                    call.u64(0),
                    call.u64(1) as u32,
                    call.u64(4) as u32 & POSITION != 0,
                ) else {
                    return fail(&s, call, 0, NOT_FOUND);
                };
                let text = &menus.get(h).unwrap()[i].text;
                let capacity = call.u64(3) as i32;
                if call.u64(2) == 0 || capacity == 0 {
                    return call.set_return_u64(super::window::text_units(text, wide));
                }
                if capacity < 0 {
                    return fail(&s, call, 0, 87);
                }
                match write_truncated(&s, wide, text, call.u64(2), capacity as u64) {
                    Some(n) => call.set_return_u64(n),
                    None => fail(&s, call, 0, 998),
                }
            },
        );
    }
    for (function, wide) in [("LoadMenuA", false), ("LoadMenuW", true)] {
        let s = state.clone();
        registry.register(
            MENU_LOAD,
            Evidence::Documented,
            DLLS,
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
                let data = match resource::find(module, &tequila_pe::ResourceId::Id(4), &name, 0) {
                    Ok(data) => data,
                    Err(e) => return fail(&s, call, 0, e),
                };
                if data.size > 1024 * 1024 {
                    return fail(&s, call, 0, 8);
                }
                let mut bytes = vec![0; data.size as usize];
                if s.host
                    .read(
                        (module.base + u64::from(data.data_rva)) as usize,
                        &mut bytes,
                    )
                    .is_err()
                {
                    return fail(&s, call, 0, 998);
                }
                let items = match parse(&bytes) {
                    Ok(items) => items,
                    Err(e) => return fail(&s, call, 0, e),
                };
                call.set_return_u64(materialize(
                    &mut s.menus.lock().expect("menus mutex"),
                    items,
                ));
            },
        );
    }
    for function in ["TrackPopupMenu", "TrackPopupMenuEx"] {
        let s = state.clone();
        registry.register(
            MENU_TRACK,
            Evidence::Documented,
            DLLS,
            function,
            if function == "TrackPopupMenu" { 7 } else { 6 },
            move |call| {
                let hwnd = if function == "TrackPopupMenu" {
                    call.u64(5)
                } else {
                    call.u64(4)
                };
                let x = call.u64(2) as i32;
                let y = call.u64(3) as i32;
                if !super::menu_ui::begin_tracking(&s, hwnd, call.u64(0), call.u64(1) as u32, x, y)
                {
                    return fail(&s, call, 0, BAD_MENU);
                }
                let flags = call.u64(1) as u32;
                loop {
                    if let Some(result) = s
                        .tracked_results
                        .lock()
                        .expect("tracked results mutex")
                        .remove(&hwnd)
                    {
                        call.set_return_u64(if flags & 0x0100 != 0 {
                            result.unwrap_or(0).into()
                        } else {
                            u64::from(result.is_some())
                        });
                        break;
                    }
                    if let Err(code) = super::place::pump_host_events(&s) {
                        return fail(&s, call, 0, code as u32);
                    }
                    std::thread::yield_now();
                }
            },
        );
    }
    for function in ["LoadMenuIndirectA", "LoadMenuIndirectW"] {
        let s = state.clone();
        registry.register(
            MENU_LOAD,
            Evidence::Documented,
            DLLS,
            function,
            1,
            move |call| {
                let Some(bytes) = read_bytes(&s, call.u64(0), 64 * 1024) else {
                    return fail(&s, call, 0, 998);
                };
                let items = match parse(&bytes) {
                    Ok(items) => items,
                    Err(e) => return fail(&s, call, 0, e),
                };
                call.set_return_u64(materialize(
                    &mut s.menus.lock().expect("menus mutex"),
                    items,
                ));
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn extended_templates_reject_truncation_bad_headers_and_unfinished_popups() {
        // One checked command, id 0x12345678, text "A". Final DWORD padding
        // is not needed because no following item is read.
        let valid = [
            1, 0, 4, 0, 0, 0, 0, 0, 0, 0, 0, 0, 8, 0, 0, 0, 0x78, 0x56, 0x34, 0x12, 0x80, 0, 65, 0,
            0, 0,
        ];
        assert!(parse(&valid).is_ok());
        for end in 0..valid.len() {
            assert!(parse(&valid[..end]).is_err(), "truncated at {end}");
        }
        for (offset, value) in [(0, 2), (2, 0), (2, 5), (20, 0), (20, 0x82), (20, 0x81)] {
            let mut malformed = valid;
            malformed[offset] = value;
            assert!(parse(&malformed).is_err(), "byte {offset} = {value}");
        }
        // Every popup is itself the last item and has an empty label and
        // help id. Reject excessive nesting before using the host stack up.
        let mut nested = valid[..8].to_vec();
        for _ in 0..66 {
            nested.extend([0; 12]);
            nested.extend([0x81, 0, 0, 0, 0, 0, 0, 0]);
        }
        nested.extend(&valid[8..]);
        assert!(matches!(parse(&nested), Err(1812)));
    }
    #[test]
    fn malformed_templates_fail_without_allocating_menus() {
        for bytes in [
            &[][..],
            &[0, 0, 0],
            &[0, 0, 0, 0, 128, 0, 1, 0, 65, 0],
            &[0, 0, 255, 255],
            &[0, 0, 0, 0, 144, 0, 0, 0],
        ] {
            assert!(parse(bytes).is_err());
        }
        assert!(matches!(parse(&[1, 0, 4, 0]), Err(1812)));
    }
}
