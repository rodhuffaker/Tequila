//! Operating system version checks used during application startup.

use std::sync::Arc;

use tequila_abi::ImportCall;
use tequila_host::Host;

use super::{
    state::ProcessState,
    win32::{ERROR_INVALID_PARAMETER, ERROR_NOACCESS},
    window::{read_bytes, u32_at, write_bytes},
};
use crate::{evidence::Evidence, registry::Registry};
use tequila_memory::FastMemory;
use tequila_pe::ResourceId;

const DLLS: &[&str] = &["kernel32.dll", "kernelbase.dll"];
const VERIFY: &str = "VERSION.VERIFY";
const VER_MAJORVERSION: u32 = 0x02;
const VER_MINORVERSION: u32 = 0x01;
const VER_BUILDNUMBER: u32 = 0x04;
const VER_PLATFORMID: u32 = 0x08;
const VER_SP_MINORVERSION: u32 = 0x10;
const VER_SPMAJOR: u32 = 0x20;
const VER_SUITENAME: u32 = 0x40;
const VER_PRODUCT_TYPE: u32 = 0x80;
const ERROR_OLD_WIN_VERSION: u32 = 1150;

// Tequila currently presents a Windows 10 workstation environment.
const GUEST_VERSION: [u32; 8] = [0, 10, 19045, 2, 0, 0, 0, 1];

fn version_resource<H: Host>(s: &ProcessState<'_, H>, filename: &str) -> Option<Vec<u8>> {
    let normalize = |path: &str| path.replace('/', "\\").to_lowercase();
    let target = normalize(filename);
    let target_name = target.rsplit('\\').next().unwrap_or(&target);
    let modules = s.modules.lock().expect("modules mutex");
    let module = modules.iter().find(|module| {
        module.path.as_deref().is_some_and(|path| {
            let path = normalize(path);
            path == target || path.rsplit('\\').next() == Some(target_name)
        })
    })?;
    let data =
        super::resource::find(module, &ResourceId::Id(16), &ResourceId::Id(1), 0x0409).ok()?;
    let mut bytes = vec![0; data.size as usize];
    s.host
        .read(
            (module.base + u64::from(data.data_rva)) as usize,
            &mut bytes,
        )
        .ok()?;
    Some(bytes)
}

fn fixed_file_info_offset(bytes: &[u8]) -> Option<usize> {
    if bytes.len() < 6 || u16::from_le_bytes(bytes[0..2].try_into().ok()?) as usize > bytes.len() {
        return None;
    }
    let mut at = 6usize;
    loop {
        let unit = u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().ok()?);
        at += 2;
        if unit == 0 {
            break;
        }
    }
    let value_at = (at + 3) & !3;
    let value_len = u16::from_le_bytes(bytes[2..4].try_into().ok()?) as usize;
    (value_len >= 52 && value_at.checked_add(52)? <= bytes.len()).then_some(value_at)
}

pub(super) fn register<'h, H: Host + Sync>(
    registry: &mut Registry<'h>,
    state: &Arc<ProcessState<'h, H>>,
) {
    for (name, wide) in [
        ("GetFileVersionInfoSizeW", true),
        ("GetFileVersionInfoSizeA", false),
    ] {
        let s = state.clone();
        registry.register(
            "VERSION.FILE.INFO.SIZE",
            Evidence::Documented,
            &["version.dll"],
            name,
            2,
            move |call| {
                let filename = if wide {
                    super::guest::read_wide(s.host, call.u64(0) as usize, 32_767)
                } else {
                    super::guest::read_ansi(s.host, call.u64(0) as usize, 32_767)
                };
                let Ok(filename) = filename else {
                    s.set_last_error(ERROR_NOACCESS);
                    return call.set_return_u64(0);
                };
                if call.u64(1) != 0
                    && s.host
                        .write(call.u64(1) as usize, &0u32.to_le_bytes())
                        .is_err()
                {
                    s.set_last_error(ERROR_NOACCESS);
                    return call.set_return_u64(0);
                }
                let Some(bytes) = version_resource(&s, &filename) else {
                    s.set_last_error(1812); // ERROR_RESOURCE_DATA_NOT_FOUND
                    return call.set_return_u64(0);
                };
                call.set_return_u64(bytes.len() as u64);
            },
        );
    }
    for (name, wide) in [("VerQueryValueW", true), ("VerQueryValueA", false)] {
        let s = state.clone();
        registry.register(
            "VERSION.QUERY.VALUE",
            Evidence::Documented,
            &["version.dll"],
            name,
            4,
            move |call| {
                let (block, query, output, length) = (
                    call.u64(0),
                    call.u64(1) as usize,
                    call.u64(2) as usize,
                    call.u64(3) as usize,
                );
                let subblock = if wide {
                    super::guest::read_wide(s.host, query, 32_767)
                } else {
                    super::guest::read_ansi(s.host, query, 32_767)
                };
                let Ok(subblock) = subblock else {
                    return call.set_return_u64(0);
                };
                if subblock != "\\" || block == 0 || output == 0 || length == 0 {
                    return call.set_return_u64(0);
                }
                let Some(header) = read_bytes(&s, block, 6) else {
                    return call.set_return_u64(0);
                };
                let size = u16::from_le_bytes([header[0], header[1]]) as usize;
                if size < 6 || size > 1_048_576 {
                    return call.set_return_u64(0);
                }
                let Some(bytes) = read_bytes(&s, block, size) else {
                    return call.set_return_u64(0);
                };
                let Some(value_at) = fixed_file_info_offset(&bytes) else {
                    return call.set_return_u64(0);
                };
                let mut outputs = Vec::with_capacity(12);
                outputs.extend_from_slice(&(block + value_at as u64).to_le_bytes());
                outputs.extend_from_slice(&52u32.to_le_bytes());
                if s.host.write(output, &outputs[..8]).is_err()
                    || s.host.write(length, &outputs[8..]).is_err()
                {
                    s.set_last_error(ERROR_NOACCESS);
                    return call.set_return_u64(0);
                }
                call.set_return_u64(1);
            },
        );
    }
    for (name, wide) in [
        ("GetFileVersionInfoW", true),
        ("GetFileVersionInfoA", false),
    ] {
        let s = state.clone();
        registry.register(
            "VERSION.FILE.INFO.GET",
            Evidence::Documented,
            &["version.dll"],
            name,
            4,
            move |call| {
                let filename = if wide {
                    super::guest::read_wide(s.host, call.u64(0) as usize, 32_767)
                } else {
                    super::guest::read_ansi(s.host, call.u64(0) as usize, 32_767)
                };
                let Ok(filename) = filename else {
                    s.set_last_error(ERROR_NOACCESS);
                    return call.set_return_u64(0);
                };
                let Some(bytes) = version_resource(&s, &filename) else {
                    s.set_last_error(1812);
                    return call.set_return_u64(0);
                };
                let length = call.u64(2) as usize;
                if length < bytes.len() {
                    s.set_last_error(122); // ERROR_INSUFFICIENT_BUFFER
                    return call.set_return_u64(0);
                }
                if s.host.write(call.u64(3) as usize, &bytes).is_err() {
                    s.set_last_error(ERROR_NOACCESS);
                    return call.set_return_u64(0);
                }
                call.set_return_u64(1);
            },
        );
    }
    for (name, wide) in [("EnumSystemLocalesW", true), ("EnumSystemLocalesA", false)] {
        let s = state.clone();
        registry.register(
            "SYSTEM.LOCALE.ENUMERATE",
            Evidence::Documented,
            &["kernel32.dll", "kernelbase.dll"],
            name,
            2,
            move |call| {
                let callback = call.u64(0);
                if callback == 0 {
                    return call.set_return_u64(0);
                }
                let locale = if wide {
                    "00000409"
                        .encode_utf16()
                        .flat_map(u16::to_le_bytes)
                        .collect::<Vec<_>>()
                } else {
                    b"00000409".to_vec()
                };
                let mut locale = locale;
                locale.extend(if wide { &[0, 0][..] } else { &[0][..] });
                let Ok(heap) = s.heaps.process_heap() else {
                    return call.set_return_u64(0);
                };
                let Ok(buffer) = s.heaps.alloc(heap, locale.len(), false) else {
                    return call.set_return_u64(0);
                };
                if s.host.write(buffer, &locale).is_err() {
                    let _ = s.heaps.free(heap, buffer);
                    return call.set_return_u64(0);
                }
                let result = super::window::call_guest(callback, &[buffer as u64]);
                let _ = s.heaps.free(heap, buffer);
                match result {
                    Ok(value) => call.set_return_u64(u64::from(value != 0)),
                    Err(code) => call.request_exit(code),
                }
            },
        );
    }

    let s = state.clone();
    registry.register(
        "SYSTEM.LOGICAL.PROCESSORS.GET",
        Evidence::Documented,
        DLLS,
        "GetLogicalProcessorInformation",
        2,
        move |call| {
            let (buffer, length_ptr) = (call.u64(0) as usize, call.u64(1) as usize);
            if length_ptr == 0 {
                return call.set_return_u64(0);
            }
            let available = std::thread::available_parallelism()
                .map(usize::from)
                .unwrap_or(1)
                .clamp(1, 64);
            let required = (available * 32) as u32;
            let supplied = read_bytes(&s, length_ptr as u64, 4)
                .and_then(|bytes| bytes.get(..4).and_then(|b| b.try_into().ok()))
                .map(u32::from_le_bytes)
                .unwrap_or(0) as usize;
            if s.host.write(length_ptr, &required.to_le_bytes()).is_err() {
                return call.set_return_u64(0);
            }
            if buffer == 0 || supplied < required as usize {
                s.set_last_error(122); // 122
                return call.set_return_u64(0);
            }
            let mut records = vec![0u8; required as usize];
            for cpu in 0..available {
                let at = cpu * 32;
                records[at..at + 8].copy_from_slice(&(1u64 << cpu).to_le_bytes());
                // RelationshipProcessorCore is zero; the remaining union is
                // zero initialized, including the core flags.
            }
            if s.host.write(buffer, &records).is_err() {
                s.set_last_error(ERROR_NOACCESS);
                return call.set_return_u64(0);
            }
            call.set_return_u64(1);
        },
    );

    let s = state.clone();
    registry.register(
        "TEXT.COMPARE.ORDINAL",
        Evidence::Documented,
        DLLS,
        "CompareStringOrdinal",
        5,
        move |call| {
            let (left, left_len, right, right_len, ignore_case) = (
                call.u64(0) as usize,
                call.u64(1) as i32,
                call.u64(2) as usize,
                call.u64(3) as i32,
                call.u64(4) != 0,
            );
            let read = |ptr: usize, length: i32| -> Option<Vec<u16>> {
                if ptr == 0 {
                    return None;
                }
                if length == -1 {
                    let text = super::guest::read_wide(s.host, ptr, 32_767).ok()?;
                    return Some(text.encode_utf16().collect());
                }
                if length < 0 || length > 32_767 {
                    return None;
                }
                let mut bytes = vec![0u8; length as usize * 2];
                s.host.read(ptr, &mut bytes).ok()?;
                Some(
                    bytes
                        .chunks_exact(2)
                        .map(|b| u16::from_le_bytes([b[0], b[1]]))
                        .collect(),
                )
            };
            let (Some(left), Some(right)) = (read(left, left_len), read(right, right_len)) else {
                return call.set_return_u64(0);
            };
            let ordering = if ignore_case {
                String::from_utf16_lossy(&left)
                    .to_lowercase()
                    .cmp(&String::from_utf16_lossy(&right).to_lowercase())
            } else {
                left.cmp(&right)
            };
            call.set_return_u64(match ordering {
                std::cmp::Ordering::Less => 1,
                std::cmp::Ordering::Equal => 2,
                std::cmp::Ordering::Greater => 3,
            });
        },
    );

    for (name, wide) in [("CompareStringW", true), ("CompareStringA", false)] {
        let s = state.clone();
        registry.register(
            "TEXT.COMPARE.LOCALE",
            Evidence::Documented,
            DLLS,
            name,
            6,
            move |call| {
                let (left, left_len, right, right_len, flags) = (
                    call.u64(2) as usize,
                    call.u64(3) as i32,
                    call.u64(4) as usize,
                    call.u64(5) as i32,
                    call.u64(1) as u32,
                );
                let read = |ptr: usize, length: i32| -> Option<String> {
                    if ptr == 0 || length < -1 || length == 0 || length > 32_767 {
                        return None;
                    }
                    if length == -1 {
                        return if wide {
                            super::guest::read_wide(s.host, ptr, 32_767).ok()
                        } else {
                            super::guest::read_ansi(s.host, ptr, 32_767).ok()
                        };
                    }
                    if wide {
                        let mut bytes = vec![0; length as usize * 2];
                        s.host.read(ptr, &mut bytes).ok()?;
                        Some(String::from_utf16_lossy(
                            &bytes
                                .chunks_exact(2)
                                .map(|b| u16::from_le_bytes([b[0], b[1]]))
                                .collect::<Vec<_>>(),
                        ))
                    } else {
                        let mut bytes = vec![0; length as usize];
                        s.host.read(ptr, &mut bytes).ok()?;
                        Some(String::from_utf8_lossy(&bytes).into_owned())
                    }
                };
                let (Some(left), Some(right)) = (read(left, left_len), read(right, right_len))
                else {
                    s.set_last_error(ERROR_INVALID_PARAMETER);
                    return call.set_return_u64(0);
                };
                let order = if flags & 1 != 0 {
                    left.to_lowercase().cmp(&right.to_lowercase())
                } else {
                    left.cmp(&right)
                };
                call.set_return_u64(match order {
                    std::cmp::Ordering::Less => 1,
                    std::cmp::Ordering::Equal => 2,
                    std::cmp::Ordering::Greater => 3,
                });
            },
        );
    }

    registry.register(
        "VERSION.CONDITION.SET",
        Evidence::Documented,
        DLLS,
        "VerSetConditionMask",
        3,
        |call| {
            let mut mask = call.u64(0);
            let type_mask = call.u64(1) as u32;
            let condition = call.u64(2) as u8 as u64 & 0b111;
            for bit in 0..8 {
                if type_mask & (1 << bit) != 0 {
                    let shift = bit * 3;
                    mask = (mask & !(0b111u64 << shift)) | (condition << shift);
                }
            }
            call.set_return_u64(mask);
        },
    );

    registry.register(
        "VERSION.LOCALE.SET",
        Evidence::Documented,
        DLLS,
        "SetThreadLocale",
        1,
        |call| call.set_return_u64(u64::from(call.u64(0) != 0)),
    );
    registry.register(
        "VERSION.LOCALE.GET",
        Evidence::Documented,
        DLLS,
        "GetThreadLocale",
        0,
        |call| call.set_return_u64(0x0409),
    );
    registry.register(
        "VERSION.LOCALE.UI.GET",
        Evidence::Documented,
        DLLS,
        "GetThreadUILanguage",
        0,
        |call| call.set_return_u64(0x0409),
    );
    let s = state.clone();
    registry.register(
        "VERSION.LOCALE.UI.PREFERRED.GET",
        Evidence::Documented,
        DLLS,
        "GetThreadPreferredUILanguages",
        4,
        move |call| get_thread_preferred_ui_languages(&s, call),
    );
    let s = state.clone();
    registry.register(
        "VERSION.LOCALE.UI.PREFERRED.SET",
        Evidence::Documented,
        DLLS,
        "SetThreadPreferredUILanguages",
        3,
        move |call| {
            let count_ptr = call.u64(2);
            if count_ptr != 0 {
                if s.host
                    .write(count_ptr as usize, &1u32.to_le_bytes())
                    .is_err()
                {
                    s.set_last_error(ERROR_NOACCESS);
                    return call.set_return_u64(0);
                }
            }
            s.set_last_error(0);
            call.set_return_u64(1);
        },
    );
    for (name, value) in [
        ("GetACP", 1252u64),
        ("GetOEMCP", 437u64),
        ("GetConsoleCP", 437u64),
        ("GetUserDefaultLCID", 0x0409u64),
        ("GetUserDefaultUILanguage", 0x0409u64),
        ("GetSystemDefaultUILanguage", 0x0409u64),
    ] {
        registry.register(
            "VERSION.LOCALE.INFO",
            Evidence::Documented,
            DLLS,
            name,
            0,
            move |call| {
                call.set_return_u64(value);
            },
        );
    }
    let s = state.clone();
    registry.register(
        "VERSION.LOCALE.NAME_TO_LCID",
        Evidence::Documented,
        DLLS,
        "LocaleNameToLCID",
        2,
        move |call| {
            let pointer = call.u64(0) as usize;
            let name = if pointer == 0 {
                Some("en-us".to_string())
            } else {
                super::guest::read_wide(s.host, pointer, 85).ok()
            };
            let lcid = match name.as_deref().map(str::to_ascii_lowercase).as_deref() {
                Some("") | Some("invariant") => Some(0x007f),
                Some("en-us") | Some("en_us") => Some(0x0409),
                Some("en") => Some(0x0009),
                _ => None,
            };
            if let Some(lcid) = lcid {
                s.set_last_error(0);
                call.set_return_u64(lcid);
            } else {
                s.set_last_error(ERROR_INVALID_PARAMETER);
                call.set_return_u64(0);
            }
        },
    );
    let s = state.clone();
    registry.register(
        "VERSION.LOCALE.INFO",
        Evidence::Documented,
        DLLS,
        "GetLocaleInfoEx",
        4,
        move |call| {
            let value = match call.u64(1) as u32 {
                0x0000_0002 => "English (United States)", // LOCALE_SLANGUAGE
                0x0000_0005 => "en-US",                   // LOCALE_SNAME
                0x0000_000e => ".",                       // LOCALE_SDECIMAL
                0x0000_000f => ",",                       // LOCALE_STHOUSAND
                0x0000_0010 => "3;0",                     // LOCALE_SGROUPING
                0x0000_0011 => "2",                       // LOCALE_IDIGITS
                0x0000_000d => "1",                       // LOCALE_IMEASURE
                _ => "",
            };
            let mut bytes: Vec<u8> = value.encode_utf16().flat_map(u16::to_le_bytes).collect();
            bytes.extend([0, 0]);
            let needed = (bytes.len() / 2) as u64;
            let capacity = call.u64(3) as usize;
            let output = call.u64(2) as usize;
            if output == 0 || capacity == 0 {
                call.set_return_u64(needed);
            } else if capacity < needed as usize {
                s.set_last_error(122);
                call.set_return_u64(0);
            } else if s.host.write(output, &bytes).is_err() {
                s.set_last_error(ERROR_NOACCESS);
                call.set_return_u64(0);
            } else {
                s.set_last_error(0);
                call.set_return_u64(needed);
            }
        },
    );
    let s = state.clone();
    registry.register(
        "VERSION.STRING.TYPE",
        Evidence::Documented,
        DLLS,
        "GetStringTypeW",
        4,
        move |call| {
            let kind = call.u64(0) as u32;
            let source = call.u64(1) as usize;
            let count = call.u64(2) as i32;
            let destination = call.u64(3) as usize;
            if kind != 1 || source == 0 || destination == 0 || count == 0 {
                s.set_last_error(ERROR_INVALID_PARAMETER);
                return call.set_return_u64(0);
            }
            let text = if count == -1 {
                match super::guest::read_wide(s.host, source, 32_767) {
                    Ok(text) => text,
                    Err(_) => {
                        s.set_last_error(ERROR_NOACCESS);
                        return call.set_return_u64(0);
                    }
                }
            } else if count > 0 && count <= 32_767 {
                let mut raw = vec![0u8; count as usize * 2];
                if s.host.read(source, &mut raw).is_err() {
                    s.set_last_error(ERROR_NOACCESS);
                    return call.set_return_u64(0);
                }
                String::from_utf16_lossy(
                    &raw.chunks_exact(2)
                        .map(|b| u16::from_le_bytes([b[0], b[1]]))
                        .collect::<Vec<_>>(),
                )
            } else {
                s.set_last_error(ERROR_INVALID_PARAMETER);
                return call.set_return_u64(0);
            };
            let mut output = Vec::with_capacity(text.encode_utf16().count() * 2);
            for ch in text.chars() {
                let flags: u16 = if ch.is_ascii_uppercase() {
                    0x0001 | 0x0100
                } else if ch.is_ascii_lowercase() {
                    0x0002 | 0x0100
                } else if ch.is_ascii_digit() {
                    0x0004 | 0x0080
                } else if ch.is_whitespace() {
                    0x0008 | if ch == ' ' || ch == '\t' { 0x0040 } else { 0 }
                } else if ch.is_control() {
                    0x0020
                } else if ch.is_ascii_punctuation() {
                    0x0010
                } else if ch.is_alphabetic() {
                    0x0100
                } else {
                    0
                };
                output.extend(flags.to_le_bytes());
            }
            if s.host.write(destination, &output).is_err() {
                s.set_last_error(ERROR_NOACCESS);
                call.set_return_u64(0);
            } else {
                s.set_last_error(0);
                call.set_return_u64(1);
            }
        },
    );
    let s = state.clone();
    registry.register(
        "VERSION.LOCALE.MAP",
        Evidence::Documented,
        DLLS,
        "LCMapStringEx",
        9,
        move |call| {
            let flags = call.u64(1) as u32;
            let source = call.u64(2) as usize;
            let count = call.u64(3) as i32;
            let output = call.u64(4) as usize;
            let capacity = call.u64(5) as usize;
            if source == 0 || count == 0 || flags & 0x0000_0400 != 0 {
                s.set_last_error(ERROR_INVALID_PARAMETER);
                return call.set_return_u64(0);
            }
            let source_text = if count == -1 {
                match super::guest::read_wide(s.host, source, 32_767) {
                    Ok(text) => text,
                    Err(_) => {
                        s.set_last_error(ERROR_NOACCESS);
                        return call.set_return_u64(0);
                    }
                }
            } else if count > 0 && count <= 32_767 {
                let mut raw = vec![0u8; count as usize * 2];
                if s.host.read(source, &mut raw).is_err() {
                    s.set_last_error(ERROR_NOACCESS);
                    return call.set_return_u64(0);
                }
                String::from_utf16_lossy(
                    &raw.chunks_exact(2)
                        .map(|b| u16::from_le_bytes([b[0], b[1]]))
                        .collect::<Vec<_>>(),
                )
            } else {
                s.set_last_error(ERROR_INVALID_PARAMETER);
                return call.set_return_u64(0);
            };
            let mapped: String = source_text
                .chars()
                .flat_map(|ch| {
                    if flags & 0x0000_0200 != 0 {
                        ch.to_uppercase().collect::<Vec<_>>()
                    } else if flags & 0x0000_0100 != 0 {
                        ch.to_lowercase().collect::<Vec<_>>()
                    } else {
                        vec![ch]
                    }
                })
                .collect();
            let mut units: Vec<u16> = mapped.encode_utf16().collect();
            let had_nul = count == -1;
            if had_nul {
                units.push(0);
            }
            let needed = units.len();
            if output == 0 || capacity == 0 {
                return call.set_return_u64(needed as u64);
            }
            if capacity < needed {
                s.set_last_error(122);
                return call.set_return_u64(0);
            }
            let bytes: Vec<u8> = units.iter().copied().flat_map(u16::to_le_bytes).collect();
            if s.host.write(output, &bytes).is_err() {
                s.set_last_error(ERROR_NOACCESS);
                call.set_return_u64(0);
            } else {
                s.set_last_error(0);
                call.set_return_u64(needed as u64);
            }
        },
    );
    let s = state.clone();
    registry.register(
        "VERSION.LOCALE.CODEPAGE",
        Evidence::Documented,
        DLLS,
        "GetCPInfo",
        2,
        move |call| {
            let code_page = call.u64(0) as u32;
            if !matches!(code_page, 0 | 437 | 1252 | 28591 | 65001) {
                s.set_last_error(ERROR_INVALID_PARAMETER);
                return call.set_return_u64(0);
            }
            let mut info = [0u8; 18];
            info[0..4]
                .copy_from_slice(&(if code_page == 65001 { 4u32 } else { 1u32 }).to_le_bytes());
            info[4] = b'?';
            if call.u64(1) == 0 || s.host.write(call.u64(1) as usize, &info).is_err() {
                s.set_last_error(ERROR_NOACCESS);
                return call.set_return_u64(0);
            }
            s.set_last_error(0);
            call.set_return_u64(1);
        },
    );
    let s = state.clone();
    registry.register(
        "VERSION.LOCALE.CODEPAGE",
        Evidence::Documented,
        DLLS,
        "GetCPInfoExW",
        3,
        move |call| {
            const ERROR_INVALID_FLAGS: u32 = 1004;
            const CPINFOEXW_SIZE: usize = 544;

            let requested = call.u64(0) as u32;
            let flags = call.u64(1) as u32;
            let output = call.u64(2) as usize;
            if flags != 0 || output == 0 {
                s.set_last_error(if flags != 0 {
                    ERROR_INVALID_FLAGS
                } else {
                    ERROR_INVALID_PARAMETER
                });
                return call.set_return_u64(0);
            }

            let code_page: u32 = match requested {
                0 | 3 | 1252 => 1252,
                1 | 437 => 437,
                28591 => 28591,
                65001 => 65001,
                _ => {
                    s.set_last_error(ERROR_INVALID_PARAMETER);
                    return call.set_return_u64(0);
                }
            };
            let mut info = [0u8; CPINFOEXW_SIZE];
            let max_char_size = if code_page == 65001 { 4u32 } else { 1 };
            info[0..4].copy_from_slice(&max_char_size.to_le_bytes());
            info[4] = b'?';
            info[18..20].copy_from_slice(&(b'?' as u16).to_le_bytes());
            info[20..24].copy_from_slice(&code_page.to_le_bytes());
            let name = match code_page {
                437 => "OEM United States",
                1252 => "Western European (Windows)",
                28591 => "ISO 8859-1 Latin 1",
                65001 => "Unicode (UTF-8)",
                _ => unreachable!(),
            };
            for (i, unit) in name.encode_utf16().enumerate() {
                let at = 24 + i * 2;
                info[at..at + 2].copy_from_slice(&unit.to_le_bytes());
            }
            if s.host.write(output, &info).is_err() {
                s.set_last_error(ERROR_NOACCESS);
                return call.set_return_u64(0);
            }
            s.set_last_error(0);
            call.set_return_u64(1);
        },
    );
    registry.register(
        "VERSION.LOCALE.VALIDATE",
        Evidence::Documented,
        DLLS,
        "IsValidLocale",
        2,
        |call| call.set_return_u64(u64::from(call.u64(0) != 0)),
    );
    for (name, wide) in [("GetLocaleInfoW", true), ("GetLocaleInfoA", false)] {
        let s = state.clone();
        registry.register(
            "VERSION.LOCALE.DATA",
            Evidence::Documented,
            DLLS,
            name,
            4,
            move |call| get_locale_info(&s, call, wide),
        );
    }
    let s = state.clone();
    registry.register(
        "TEXT.LOCALE.MAP",
        Evidence::Documented,
        DLLS,
        "LCMapStringW",
        6,
        move |call| locale_map_wide(&s, call),
    );
    for (name, wide, upper) in [
        ("CharLowerBuffW", true, false),
        ("CharUpperBuffW", true, true),
        ("CharLowerBuffA", false, false),
        ("CharUpperBuffA", false, true),
    ] {
        let s = state.clone();
        registry.register(
            "TEXT.CASE.BUFFER",
            Evidence::Documented,
            &["user32.dll"],
            name,
            2,
            move |call| case_buffer(&s, call, wide, upper),
        );
    }
    for (name, upper) in [("CharUpperW", true), ("CharLowerW", false)] {
        let s = state.clone();
        registry.register(
            "TEXT.CASE.POINTER",
            Evidence::Documented,
            &["user32.dll"],
            name,
            1,
            move |call| case_pointer(&s, call, upper),
        );
    }
    let s = state.clone();
    registry.register(
        "VERSION.CALENDAR.ENUM",
        Evidence::Documented,
        DLLS,
        "EnumCalendarInfoW",
        4,
        move |call| enum_calendar_info(&s, call),
    );
    let s = state.clone();
    registry.register(
        "TEXT.WIDE_TO_ANSI",
        Evidence::Documented,
        DLLS,
        "WideCharToMultiByte",
        8,
        move |call| wide_char_to_multi_byte(&s, call),
    );
    let s = state.clone();
    registry.register(
        "TEXT.ANSI_TO_WIDE",
        Evidence::Documented,
        DLLS,
        "MultiByteToWideChar",
        6,
        move |call| {
            let code_page = call.u64(0) as u32;
            let source = call.u64(2) as usize;
            let count = call.u64(3) as i32;
            let output = call.u64(4) as usize;
            let capacity = call.u64(5) as usize;
            if !matches!(code_page, 0 | 437 | 1252 | 65001) || source == 0 || count == 0 {
                s.set_last_error(ERROR_INVALID_PARAMETER);
                return call.set_return_u64(0);
            }
            let text = if count == -1 {
                let raw = match super::guest::read_ansi_bytes(s.host, source, 32_767) {
                    Ok(value) => value,
                    Err(_) => {
                        s.set_last_error(ERROR_NOACCESS);
                        return call.set_return_u64(0);
                    }
                };
                if code_page == 65001 {
                    String::from_utf8_lossy(&raw).into_owned()
                } else {
                    raw.into_iter().map(char::from).collect()
                }
            } else if count > 0 && count <= 32_767 {
                let mut raw = vec![0u8; count as usize];
                if s.host.read(source, &mut raw).is_err() {
                    s.set_last_error(ERROR_NOACCESS);
                    return call.set_return_u64(0);
                }
                if code_page == 65001 {
                    String::from_utf8_lossy(&raw).into_owned()
                } else {
                    raw.into_iter().map(char::from).collect()
                }
            } else {
                s.set_last_error(ERROR_INVALID_PARAMETER);
                return call.set_return_u64(0);
            };
            let mut units: Vec<u16> = text.encode_utf16().collect();
            if count == -1 {
                units.push(0);
            }
            let needed = units.len();
            if output == 0 || capacity == 0 {
                return call.set_return_u64(needed as u64);
            }
            if capacity < needed {
                s.set_last_error(122);
                return call.set_return_u64(0);
            }
            let bytes: Vec<u8> = units.iter().copied().flat_map(u16::to_le_bytes).collect();
            if s.host.write(output, &bytes).is_err() {
                s.set_last_error(ERROR_NOACCESS);
                call.set_return_u64(0);
            } else {
                s.set_last_error(0);
                call.set_return_u64(needed as u64);
            }
        },
    );
    register_bstr(registry, state);
    registry.register(
        "VERSION.LOCALE.VALIDATE",
        Evidence::Documented,
        DLLS,
        "IsValidCodePage",
        1,
        |call| call.set_return_u64(u64::from(call.u64(0) != 0)),
    );
    for (name, wide) in [("OutputDebugStringA", false), ("OutputDebugStringW", true)] {
        let s = state.clone();
        registry.register(
            "VERSION.DEBUG.STRING",
            Evidence::Documented,
            DLLS,
            name,
            1,
            move |call| {
                if wide {
                    let _ = super::guest::read_wide(s.host, call.u64(0) as usize, 32_767);
                } else {
                    let _ = super::guest::read_ansi(s.host, call.u64(0) as usize, 32_767);
                }
            },
        );
    }

    registry.register(
        "VERSION.LEGACY.GET",
        Evidence::Documented,
        DLLS,
        "GetVersion",
        0,
        |call| call.set_return_u64((19045u64 << 16) | 10),
    );
    registry.register(
        "PROCESS.ERROR.MODE",
        Evidence::Documented,
        DLLS,
        "SetErrorMode",
        1,
        |call| {
            let _new_mode = call.u64(0);
            call.set_return_u64(0);
        },
    );
    for (name, extended) in [("VirtualQuery", false), ("VirtualQueryEx", true)] {
        let s = state.clone();
        registry.register(
            "MEMORY.QUERY",
            Evidence::Documented,
            DLLS,
            name,
            if extended { 4 } else { 3 },
            move |call| virtual_query(&s, call, extended),
        );
    }
    registry.register(
        "INPUT.KEYBOARD.LAYOUT",
        Evidence::Documented,
        &["user32.dll"],
        "GetKeyboardLayout",
        1,
        |call| call.set_return_u64(0x0409_0409),
    );
    registry.register(
        "INPUT.KEYBOARD.MAP",
        Evidence::Documented,
        &["user32.dll"],
        "MapVirtualKeyW",
        2,
        |call| call.set_return_u64(map_virtual_key(call.u64(0) as u32, call.u64(1) as u32) as u64),
    );
    let s = state.clone();
    registry.register(
        "INPUT.KEYBOARD.LAYOUT.LIST",
        Evidence::Documented,
        &["user32.dll"],
        "GetKeyboardLayoutList",
        2,
        move |call| {
            if call.u64(0) == 0 || call.u64(1) == 0 {
                return call.set_return_u64(1);
            }
            if s.host
                .write(call.u64(1) as usize, &0x0409_0409u64.to_le_bytes())
                .is_err()
            {
                return call.set_return_u64(0);
            }
            call.set_return_u64(1);
        },
    );
    let s = state.clone();
    registry.register(
        "INPUT.KEYBOARD.LAYOUT.NAME",
        Evidence::Documented,
        &["user32.dll"],
        "GetKeyboardLayoutNameW",
        1,
        move |call| {
            let text: Vec<u16> = "00000409".encode_utf16().chain([0]).collect();
            let bytes: Vec<u8> = text.iter().flat_map(|u| u.to_le_bytes()).collect();
            if s.host.write(call.u64(0) as usize, &bytes).is_ok() {
                call.set_return_u64(1);
            } else {
                call.set_return_u64(0);
            }
        },
    );
    let s = state.clone();
    registry.register(
        "GDI.PLUS.STARTUP",
        Evidence::Documented,
        &["gdiplus.dll"],
        "GdiplusStartup",
        3,
        move |call| {
            if call.u64(0) == 0
                || s.host
                    .write(call.u64(0) as usize, &1u64.to_le_bytes())
                    .is_err()
            {
                return call.set_return_u64(2); // InvalidParameter
            }
            call.set_return_u64(0); // Ok
        },
    );
    registry.register(
        "GDI.PLUS.SHUTDOWN",
        Evidence::Documented,
        &["gdiplus.dll"],
        "GdiplusShutdown",
        1,
        |_| {},
    );
    let s = state.clone();
    registry.register(
        "GDI.PLUS.MEMORY.ALLOC",
        Evidence::Documented,
        &["gdiplus.dll"],
        "GdipAlloc",
        1,
        move |call| {
            let size = call.u64(0) as usize;
            let pointer = s
                .heaps
                .process_heap()
                .ok()
                .and_then(|heap| s.heaps.alloc(heap, size, false).ok())
                .unwrap_or(0);
            call.set_return_u64(pointer as u64);
        },
    );
    let s = state.clone();
    registry.register(
        "GDI.PLUS.MEMORY.FREE",
        Evidence::Documented,
        &["gdiplus.dll"],
        "GdipFree",
        1,
        move |call| {
            let pointer = call.u64(0) as usize;
            if pointer != 0 {
                if let Ok(heap) = s.heaps.process_heap() {
                    let _ = s.heaps.free(heap, pointer);
                }
            }
        },
    );
    let s = state.clone();
    registry.register(
        "GDI.PLUS.BITMAP.CREATE",
        Evidence::Inferred,
        &["gdiplus.dll"],
        "GdipCreateBitmapFromScan0",
        6,
        move |call| {
            let (width, height, stride, format, pixels, output) = (
                call.u64(0) as i32,
                call.u64(1) as i32,
                call.u64(2) as i32,
                call.u64(3) as u32,
                call.u64(4) as usize,
                call.u64(5) as usize,
            );
            if width <= 0 || height <= 0 || output == 0 {
                return call.set_return_u64(2); // InvalidParameter
            }
            let row_bytes = (width as usize).checked_mul(4);
            let Some(row_bytes) = row_bytes else {
                return call.set_return_u64(2);
            };
            let stride = if stride == 0 {
                row_bytes
            } else {
                stride.unsigned_abs() as usize
            };
            let Some(pixel_bytes) = stride.checked_mul(height as usize) else {
                return call.set_return_u64(2);
            };
            let Ok(heap) = s.heaps.process_heap() else {
                return call.set_return_u64(3); // OutOfMemory
            };
            let mut owns_pixels = false;
            let pixel_address = if pixels != 0 {
                pixels
            } else {
                let Ok(address) = s.heaps.alloc(heap, pixel_bytes.max(1), true) else {
                    return call.set_return_u64(3);
                };
                owns_pixels = true;
                address
            };
            let Ok(bitmap) = s.heaps.alloc(heap, 40, true) else {
                if owns_pixels {
                    let _ = s.heaps.free(heap, pixel_address);
                }
                return call.set_return_u64(3);
            };
            let mut object = [0u8; 40];
            object[0..8].copy_from_slice(&0x5445_5155_494c_4147u64.to_le_bytes());
            object[8..12].copy_from_slice(&(width as u32).to_le_bytes());
            object[12..16].copy_from_slice(&(height as u32).to_le_bytes());
            object[16..20].copy_from_slice(&(stride as u32).to_le_bytes());
            object[20..24].copy_from_slice(&format.to_le_bytes());
            object[24..32].copy_from_slice(&(pixel_address as u64).to_le_bytes());
            object[32..36].copy_from_slice(&u32::from(owns_pixels).to_le_bytes());
            if s.host.write(bitmap, &object).is_err()
                || s.host
                    .write(output, &(bitmap as u64).to_le_bytes())
                    .is_err()
            {
                let _ = s.heaps.free(heap, bitmap);
                if owns_pixels {
                    let _ = s.heaps.free(heap, pixel_address);
                }
                return call.set_return_u64(2);
            }
            call.set_return_u64(0); // Ok
        },
    );
    let s = state.clone();
    registry.register(
        "GDI.PLUS.BITMAP.DISPOSE",
        Evidence::Inferred,
        &["gdiplus.dll"],
        "GdipDisposeImage",
        1,
        move |call| {
            let bitmap = call.u64(0) as usize;
            if bitmap == 0 {
                return call.set_return_u64(2);
            }
            let mut object = [0u8; 40];
            if s.host.read(bitmap, &mut object).is_err()
                || u64::from_le_bytes(object[0..8].try_into().expect("magic"))
                    != 0x5445_5155_494c_4147
            {
                return call.set_return_u64(2);
            }
            let pixels = u64::from_le_bytes(object[24..32].try_into().expect("pixels")) as usize;
            let owns_pixels =
                u32::from_le_bytes(object[32..36].try_into().expect("ownership")) != 0;
            if let Ok(heap) = s.heaps.process_heap() {
                if owns_pixels {
                    let _ = s.heaps.free(heap, pixels);
                }
                let _ = s.heaps.free(heap, bitmap);
            }
            call.set_return_u64(0);
        },
    );
    let s = state.clone();
    registry.register(
        "GDI.PLUS.GRAPHICS.CREATE",
        Evidence::Inferred,
        &["gdiplus.dll"],
        "GdipGetImageGraphicsContext",
        2,
        move |call| {
            let (image, output) = (call.u64(0) as usize, call.u64(1) as usize);
            if image == 0 || output == 0 {
                return call.set_return_u64(2);
            }
            let Ok(heap) = s.heaps.process_heap() else {
                return call.set_return_u64(3);
            };
            let Ok(graphics) = s.heaps.alloc(heap, 16, true) else {
                return call.set_return_u64(3);
            };
            let mut object = [0u8; 16];
            object[0..8].copy_from_slice(&0x5445_5155_494c_4752u64.to_le_bytes());
            object[8..16].copy_from_slice(&(image as u64).to_le_bytes());
            if s.host.write(graphics, &object).is_err()
                || s.host
                    .write(output, &(graphics as u64).to_le_bytes())
                    .is_err()
            {
                let _ = s.heaps.free(heap, graphics);
                return call.set_return_u64(2);
            }
            call.set_return_u64(0);
        },
    );
    let s = state.clone();
    registry.register(
        "GDI.PLUS.GRAPHICS.DISPOSE",
        Evidence::Inferred,
        &["gdiplus.dll"],
        "GdipDeleteGraphics",
        1,
        move |call| {
            let graphics = call.u64(0) as usize;
            if graphics != 0 {
                if let Ok(heap) = s.heaps.process_heap() {
                    let _ = s.heaps.free(heap, graphics);
                }
            }
            call.set_return_u64(0);
        },
    );
    for (name, argc) in [
        ("GdipSetSmoothingMode", 2),
        ("GdipSetPixelOffsetMode", 2),
        ("GdipSetCompositingMode", 2),
        ("GdipSetCompositingQuality", 2),
        ("GdipSetInterpolationMode", 2),
        ("GdipSetPageUnit", 2),
        ("GdipSetPageScale", 2),
        ("GdipSetTextRenderingHint", 2),
        ("GdipSetTextContrast", 2),
        ("GdipSetWorldTransform", 2),
        ("GdipTranslateWorldTransform", 4),
        ("GdipScaleWorldTransform", 4),
        ("GdipResetWorldTransform", 1),
        ("GdipResetClip", 1),
        ("GdipSetStringFormatTrimming", 2),
        ("GdipSetStringFormatAlign", 2),
        ("GdipSetStringFormatLineAlign", 2),
        ("GdipSetStringFormatFlags", 2),
        ("GdipSetStringFormatHotkeyPrefix", 2),
        ("GdipSetStringFormatMeasurableCharacterRanges", 3),
    ] {
        registry.register(
            "GDI.PLUS.GRAPHICS.SETTING",
            Evidence::Inferred,
            &["gdiplus.dll"],
            name,
            argc,
            |call| call.set_return_u64(0),
        );
    }
    let s = state.clone();
    registry.register(
        "GDI.PLUS.STRING_FORMAT.CREATE",
        Evidence::Inferred,
        &["gdiplus.dll"],
        "GdipCreateStringFormat",
        3,
        move |call| {
            let output = call.u64(2) as usize;
            if output == 0 {
                return call.set_return_u64(2);
            }
            let Ok(heap) = s.heaps.process_heap() else {
                return call.set_return_u64(3);
            };
            let Ok(format) = s.heaps.alloc(heap, 16, true) else {
                return call.set_return_u64(3);
            };
            if s.host
                .write(format, &0x5445_5155_494c_5346u64.to_le_bytes())
                .is_err()
                || s.host
                    .write(output, &(format as u64).to_le_bytes())
                    .is_err()
            {
                let _ = s.heaps.free(heap, format);
                return call.set_return_u64(2);
            }
            call.set_return_u64(0);
        },
    );
    let s = state.clone();
    registry.register(
        "GDI.PLUS.STRING_FORMAT.DISPOSE",
        Evidence::Inferred,
        &["gdiplus.dll"],
        "GdipDeleteStringFormat",
        1,
        move |call| {
            let format = call.u64(0) as usize;
            if format != 0 {
                if let Ok(heap) = s.heaps.process_heap() {
                    let _ = s.heaps.free(heap, format);
                }
            }
            call.set_return_u64(0);
        },
    );
    let s = state.clone();
    registry.register(
        "GDI.PLUS.STRING_FORMAT.DEFAULT",
        Evidence::Inferred,
        &["gdiplus.dll"],
        "GdipStringFormatGetGenericTypographic",
        1,
        move |call| {
            let output = call.u64(0) as usize;
            if output == 0 {
                return call.set_return_u64(2);
            }
            let Ok(heap) = s.heaps.process_heap() else {
                return call.set_return_u64(3);
            };
            let Ok(format) = s.heaps.alloc(heap, 16, true) else {
                return call.set_return_u64(3);
            };
            if s.host
                .write(format, &0x5445_5155_494c_5346u64.to_le_bytes())
                .is_err()
                || s.host
                    .write(output, &(format as u64).to_le_bytes())
                    .is_err()
            {
                let _ = s.heaps.free(heap, format);
                return call.set_return_u64(2);
            }
            call.set_return_u64(0);
        },
    );
    let s = state.clone();
    registry.register(
        "GDI.PLUS.STRING_FORMAT.CLONE",
        Evidence::Inferred,
        &["gdiplus.dll"],
        "GdipCloneStringFormat",
        2,
        move |call| {
            let (source, output) = (call.u64(0) as usize, call.u64(1) as usize);
            if source == 0 || output == 0 {
                return call.set_return_u64(2);
            }
            let mut object = [0u8; 16];
            if s.host.read(source, &mut object).is_err() {
                return call.set_return_u64(2);
            }
            let Ok(heap) = s.heaps.process_heap() else {
                return call.set_return_u64(3);
            };
            let Ok(format) = s.heaps.alloc(heap, object.len(), true) else {
                return call.set_return_u64(3);
            };
            if s.host.write(format, &object).is_err()
                || s.host
                    .write(output, &(format as u64).to_le_bytes())
                    .is_err()
            {
                let _ = s.heaps.free(heap, format);
                return call.set_return_u64(2);
            }
            call.set_return_u64(0);
        },
    );
    let s = state.clone();
    registry.register(
        "GDI.PLUS.REGION.CREATE",
        Evidence::Inferred,
        &["gdiplus.dll"],
        "GdipCreateRegion",
        1,
        move |call| {
            let output = call.u64(0) as usize;
            if output == 0 {
                return call.set_return_u64(2);
            }
            let Ok(heap) = s.heaps.process_heap() else {
                return call.set_return_u64(3);
            };
            let Ok(region) = s.heaps.alloc(heap, 16, true) else {
                return call.set_return_u64(3);
            };
            if s.host
                .write(region, &0x5445_5155_494c_5247u64.to_le_bytes())
                .is_err()
                || s.host
                    .write(output, &(region as u64).to_le_bytes())
                    .is_err()
            {
                let _ = s.heaps.free(heap, region);
                return call.set_return_u64(2);
            }
            call.set_return_u64(0);
        },
    );
    let s = state.clone();
    registry.register(
        "GDI.PLUS.REGION.DISPOSE",
        Evidence::Inferred,
        &["gdiplus.dll"],
        "GdipDeleteRegion",
        1,
        move |call| {
            let region = call.u64(0) as usize;
            if region != 0 {
                if let Ok(heap) = s.heaps.process_heap() {
                    let _ = s.heaps.free(heap, region);
                }
            }
            call.set_return_u64(0);
        },
    );
    for (name, wide) in [("GetVersionExW", true), ("GetVersionExA", false)] {
        let s = state.clone();
        registry.register(
            "VERSION.LEGACY.INFO",
            Evidence::Documented,
            DLLS,
            name,
            1,
            move |call| get_version_ex(&s, call, wide),
        );
    }

    for name in ["GetSystemInfo", "GetNativeSystemInfo"] {
        let s = state.clone();
        registry.register(
            "SYSTEM.INFO",
            Evidence::Documented,
            DLLS,
            name,
            1,
            move |call| {
                let mut info = [0u8; 48];
                info[0..2].copy_from_slice(&9u16.to_le_bytes());
                info[4..8].copy_from_slice(&4096u32.to_le_bytes());
                info[8..16].copy_from_slice(&0x10000u64.to_le_bytes());
                info[16..24].copy_from_slice(&0x0000_7fff_ffff_ffffu64.to_le_bytes());
                info[24..32].copy_from_slice(&1u64.to_le_bytes());
                info[32..36].copy_from_slice(&1u32.to_le_bytes());
                info[36..40].copy_from_slice(&8664u32.to_le_bytes());
                info[40..44].copy_from_slice(&65536u32.to_le_bytes());
                info[44..46].copy_from_slice(&6u16.to_le_bytes());
                if call.u64(0) == 0 || s.host.write(call.u64(0) as usize, &info).is_err() {
                    s.set_last_error(ERROR_NOACCESS);
                }
                call.set_return_u64(0);
            },
        );
    }
    for (name, is_frequency) in [
        ("QueryPerformanceCounter", false),
        ("QueryPerformanceFrequency", true),
    ] {
        let s = state.clone();
        registry.register(
            "TIME.PERFORMANCE",
            Evidence::Documented,
            DLLS,
            name,
            1,
            move |call| {
                let value = if is_frequency {
                    10_000_000u64
                } else {
                    s.tick_count().saturating_mul(10_000)
                };
                if call.u64(0) == 0
                    || s.host
                        .write(call.u64(0) as usize, &(value as i64).to_le_bytes())
                        .is_err()
                {
                    s.set_last_error(ERROR_NOACCESS);
                    call.set_return_u64(0);
                } else {
                    call.set_return_u64(1);
                }
            },
        );
    }
    let s = state.clone();
    registry.register(
        "TIME.ZONE.INFO",
        Evidence::Documented,
        DLLS,
        "GetTimeZoneInformation",
        1,
        move |call| {
            let ptr = call.u64(0);
            let mut info = [0u8; 172];
            info[0..4].copy_from_slice(&420i32.to_le_bytes());
            write_wide_field(&mut info[4..68], "US Mountain Standard Time");
            // No daylight transition dates: Arizona observes standard time all year.
            write_wide_field(&mut info[88..152], "US Mountain Standard Time");
            if ptr == 0 || s.host.write(ptr as usize, &info).is_err() {
                s.set_last_error(ERROR_NOACCESS);
                return call.set_return_u64(u32::MAX as u64);
            }
            s.set_last_error(0);
            call.set_return_u64(0); // TIME_ZONE_ID_UNKNOWN: no transition rules
        },
    );

    let s = state.clone();
    registry.register(
        "TIME.ZONE.INFO.YEAR",
        Evidence::Documented,
        DLLS,
        "GetTimeZoneInformationForYear",
        3,
        move |call| {
            let ptr = call.u64(2);
            let mut info = [0u8; 172];
            info[0..4].copy_from_slice(&420i32.to_le_bytes());
            write_wide_field(&mut info[4..68], "US Mountain Standard Time");
            // Phoenix remains on standard time throughout the year.
            write_wide_field(&mut info[88..152], "US Mountain Standard Time");
            if ptr == 0 || s.host.write(ptr as usize, &info).is_err() {
                s.set_last_error(ERROR_NOACCESS);
                return call.set_return_u64(0);
            }
            s.set_last_error(0);
            call.set_return_u64(1);
        },
    );

    let s = state.clone();
    registry.register(
        VERIFY,
        Evidence::Documented,
        DLLS,
        "VerifyVersionInfoW",
        3,
        move |call| {
            verify(&s, call);
        },
    );
}

fn map_virtual_key(code: u32, kind: u32) -> u32 {
    const LETTER_SCANS: [u32; 26] = [
        0x1e, 0x30, 0x2e, 0x20, 0x12, 0x21, 0x22, 0x23, 0x17, 0x24, 0x25, 0x26, 0x32, 0x31, 0x18,
        0x19, 0x10, 0x13, 0x1f, 0x14, 0x16, 0x2f, 0x11, 0x2d, 0x15, 0x2c,
    ];
    const DIGIT_SCANS: [u32; 10] = [0x0b, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a];
    if kind == 3 {
        return match code {
            0x30..=0x39 | 0x41..=0x5a => code,
            0x20 => 0x20,
            0x6a => b'*' as u32,
            0x6b => b'+' as u32,
            0x6d => b'-' as u32,
            0x6e => b'.' as u32,
            0x6f => b'/' as u32,
            _ => 0,
        };
    }
    if kind == 1 || kind == 2 {
        let scan = code & 0xff;
        if kind == 2 && code & 0xff00 != 0 {
            return match scan {
                0x1c => 0x0d,
                0x1d => 0x11,
                0x35 => 0x6f,
                0x38 => 0x12,
                0x47 => 0x24,
                0x48 => 0x26,
                0x49 => 0x21,
                0x4b => 0x25,
                0x4d => 0x27,
                0x4f => 0x23,
                0x50 => 0x28,
                0x51 => 0x22,
                0x52 => 0x2d,
                0x53 => 0x2e,
                _ => 0,
            };
        }
        for (i, scan_code) in LETTER_SCANS.iter().enumerate() {
            if *scan_code == scan {
                return 0x41 + i as u32;
            }
        }
        for (i, scan_code) in DIGIT_SCANS.iter().enumerate() {
            if *scan_code == scan {
                return 0x30 + i as u32;
            }
        }
        return match scan {
            0x01 => 0x1b,
            0x0e => 0x08,
            0x0f => 0x09,
            0x1c => 0x0d,
            0x1d => 0x11,
            0x2a | 0x36 => 0x10,
            0x38 => 0x12,
            0x39 => 0x20,
            _ => 0,
        };
    }
    let key = match code {
        0x41..=0x5a => LETTER_SCANS[(code - 0x41) as usize],
        0x30..=0x39 => DIGIT_SCANS[(code - 0x30) as usize],
        0x1b => 0x01,
        0x08 => 0x0e,
        0x09 => 0x0f,
        0x0d => 0x1c,
        0x10 => 0x2a,
        0x11 => 0x1d,
        0x12 => 0x38,
        0x20 => 0x39,
        0x25 => 0xe04b,
        0x26 => 0xe048,
        0x27 => 0xe04d,
        0x28 => 0xe050,
        _ => return 0,
    };
    if kind == 4 {
        key
    } else {
        key & 0xff
    }
}

fn case_buffer<H: Host>(
    state: &ProcessState<'_, H>,
    call: &mut ImportCall,
    wide: bool,
    upper: bool,
) {
    let (ptr, count) = (call.u64(0), call.u64(1) as usize);
    let unit = if wide { 2 } else { 1 };
    let Some(bytes) = read_bytes(state, ptr, count.saturating_mul(unit)) else {
        state.set_last_error(ERROR_NOACCESS);
        return call.set_return_u64(0);
    };
    let mapped = if wide {
        let mut units: Vec<u16> = bytes
            .chunks_exact(2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
            .collect();
        // See the matching fast path in `locale_map_wide`: ASCII casing
        // keeps the unit count fixed, so it can map in place.
        if units.iter().all(|&unit| unit < 0x80) {
            for unit in units.iter_mut() {
                *unit = u16::from(if upper {
                    (*unit as u8).to_ascii_uppercase()
                } else {
                    (*unit as u8).to_ascii_lowercase()
                });
            }
        } else {
            let text = String::from_utf16_lossy(&units);
            let transformed = if upper {
                text.to_uppercase()
            } else {
                text.to_lowercase()
            };
            units = transformed.encode_utf16().collect();
        }
        units.resize(count, 0);
        units
            .iter()
            .flat_map(|u| u.to_le_bytes())
            .collect::<Vec<_>>()
    } else {
        bytes
            .iter()
            .map(|b| {
                if upper {
                    b.to_ascii_uppercase()
                } else {
                    b.to_ascii_lowercase()
                }
            })
            .collect::<Vec<_>>()
    };
    if !write_bytes(state, ptr, &mapped) {
        state.set_last_error(ERROR_NOACCESS);
        return call.set_return_u64(0);
    }
    state.set_last_error(0);
    call.set_return_u64(count as u64);
}

fn case_pointer<H: Host>(state: &ProcessState<'_, H>, call: &mut ImportCall, upper: bool) {
    let value = call.u64(0);
    if value >> 16 == 0 {
        let Some(ch) = char::from_u32((value & 0xffff) as u32) else {
            return call.set_return_u64(value & 0xffff);
        };
        let mapped = if upper {
            ch.to_uppercase().next().unwrap_or(ch)
        } else {
            ch.to_lowercase().next().unwrap_or(ch)
        };
        let mut units = [0u16; 2];
        let encoded = mapped.encode_utf16(&mut units);
        return call.set_return_u64(u64::from(encoded.first().copied().unwrap_or(ch as u16)));
    }
    let pointer = value as usize;
    let Ok(text) =
        super::guest::read_wide(&FastMemory::new(state.host, &state.space), pointer, 32_767)
    else {
        state.set_last_error(ERROR_NOACCESS);
        return call.set_return_u64(0);
    };
    let mut units = Vec::with_capacity(text.len());
    for ch in text.chars() {
        let mapped = if upper {
            ch.to_uppercase().next().unwrap_or(ch)
        } else {
            ch.to_lowercase().next().unwrap_or(ch)
        };
        let mut encoded = [0u16; 2];
        let mapped_units = mapped.encode_utf16(&mut encoded);
        let mut original = [0u16; 2];
        let original_units = ch.encode_utf16(&mut original);
        if mapped_units.len() == original_units.len() {
            units.extend_from_slice(mapped_units);
        } else {
            units.extend_from_slice(original_units);
        }
    }
    let bytes: Vec<u8> = units
        .iter()
        .copied()
        .flat_map(u16::to_le_bytes)
        .chain([0, 0])
        .collect();
    if !write_bytes(state, pointer as u64, &bytes) {
        state.set_last_error(ERROR_NOACCESS);
        return call.set_return_u64(0);
    }
    call.set_return_u64(value);
}

fn write_wide_field(field: &mut [u8], value: &str) {
    for (slot, unit) in field.chunks_exact_mut(2).zip(value.encode_utf16()) {
        slot.copy_from_slice(&unit.to_le_bytes());
    }
}

fn virtual_query<H: Host>(state: &ProcessState<'_, H>, call: &mut ImportCall, extended: bool) {
    let (address, output, length) = if extended {
        (
            call.u64(1) as usize,
            call.u64(2) as usize,
            call.u64(3) as usize,
        )
    } else {
        (
            call.u64(0) as usize,
            call.u64(1) as usize,
            call.u64(2) as usize,
        )
    };
    if address == 0 || output == 0 || length < 48 {
        state.set_last_error(ERROR_INVALID_PARAMETER);
        return call.set_return_u64(0);
    }
    let page = address & !0xfff;
    let image_base = state
        .modules
        .lock()
        .expect("modules mutex")
        .iter()
        .find(|module| {
            address >= module.base as usize && address < module.base as usize + module.size
        })
        .map(|module| module.base as usize);
    let (allocation_base, protect, kind) = image_base.map_or((page, 0x04u32, 0x20000u32), |base| {
        (base, 0x20u32, 0x01000000u32)
    });
    let mut info = [0u8; 48];
    info[0..8].copy_from_slice(&(page as u64).to_le_bytes());
    info[8..16].copy_from_slice(&(allocation_base as u64).to_le_bytes());
    info[16..20].copy_from_slice(&protect.to_le_bytes());
    info[24..32].copy_from_slice(&4096u64.to_le_bytes());
    info[32..36].copy_from_slice(&0x1000u32.to_le_bytes()); // MEM_COMMIT
    info[36..40].copy_from_slice(&protect.to_le_bytes());
    info[40..44].copy_from_slice(&kind.to_le_bytes());
    if state.host.write(output, &info).is_err() {
        state.set_last_error(ERROR_NOACCESS);
        return call.set_return_u64(0);
    }
    state.set_last_error(0);
    call.set_return_u64(48);
}

fn register_bstr<'h, H: Host + Sync>(
    registry: &mut Registry<'h>,
    state: &Arc<ProcessState<'h, H>>,
) {
    let s = state.clone();
    registry.register(
        "OLE.BSTR.ALLOC",
        Evidence::Documented,
        &["oleaut32.dll"],
        "SysAllocStringLen",
        2,
        move |call| {
            let source = call.u64(0);
            let length = call.u64(1) as usize;
            let Some(size) = length.checked_mul(2).and_then(|n| n.checked_add(6)) else {
                call.set_return_u64(0);
                return;
            };
            let Ok(heap) = s.heaps.process_heap() else {
                call.set_return_u64(0);
                return;
            };
            let Ok(base) = s.heaps.alloc(heap, size, true) else {
                call.set_return_u64(0);
                return;
            };
            let byte_len = (length as u32).wrapping_mul(2).to_le_bytes();
            if s.host.write(base, &byte_len).is_err() {
                let _ = s.heaps.free(heap, base);
                call.set_return_u64(0);
                return;
            }
            if source != 0 && length != 0 {
                let Some(text) = read_bytes(&s, source, length.saturating_mul(2)) else {
                    let _ = s.heaps.free(heap, base);
                    call.set_return_u64(0);
                    return;
                };
                if s.host.write(base + 4, &text).is_err() {
                    let _ = s.heaps.free(heap, base);
                    call.set_return_u64(0);
                    return;
                }
            }
            call.set_return_u64((base + 4) as u64);
        },
    );
    let s = state.clone();
    registry.register(
        "OLE.BSTR.REALLOC",
        Evidence::Documented,
        &["oleaut32.dll"],
        "SysReAllocStringLen",
        3,
        move |call| {
            let destination = call.u64(0) as usize;
            let source = call.u64(1);
            let length = call.u64(2) as usize;
            let Some(byte_length) = length.checked_mul(2) else {
                return call.set_return_u64(0);
            };
            let Some(allocation_size) = byte_length
                .checked_add(6)
                .filter(|_| byte_length <= u32::MAX as usize)
            else {
                return call.set_return_u64(0);
            };
            if destination == 0 {
                return call.set_return_u64(0);
            }
            let mut old_bytes = [0u8; 8];
            if s.host.read(destination, &mut old_bytes).is_err() {
                return call.set_return_u64(0);
            }
            let old = u64::from_le_bytes(old_bytes);
            let text = if source == 0 || byte_length == 0 {
                Vec::new()
            } else {
                let Some(text) = read_bytes(&s, source, byte_length) else {
                    return call.set_return_u64(0);
                };
                text
            };
            let Ok(heap) = s.heaps.process_heap() else {
                return call.set_return_u64(0);
            };
            let Ok(base) = s.heaps.alloc(heap, allocation_size, true) else {
                return call.set_return_u64(0);
            };
            let prefix = (byte_length as u32).to_le_bytes();
            if s.host.write(base, &prefix).is_err()
                || (!text.is_empty() && s.host.write(base + 4, &text).is_err())
                || s.host
                    .write(destination, &((base + 4) as u64).to_le_bytes())
                    .is_err()
            {
                let _ = s.heaps.free(heap, base);
                return call.set_return_u64(0);
            }
            if old >= 4 {
                let _ = s.heaps.free(heap, (old - 4) as usize);
            }
            call.set_return_u64(1);
        },
    );
    for (name, bytes) in [("SysStringLen", false), ("SysStringByteLen", true)] {
        let s = state.clone();
        registry.register(
            "OLE.BSTR.LENGTH",
            Evidence::Documented,
            &["oleaut32.dll"],
            name,
            1,
            move |call| {
                let ptr = call.u64(0);
                let len = if ptr == 0 {
                    0
                } else {
                    s.host_u32(ptr - 4).unwrap_or(0)
                };
                call.set_return_u64(u64::from(if bytes { len } else { len / 2 }));
            },
        );
    }
    let s = state.clone();
    registry.register(
        "OLE.BSTR.FREE",
        Evidence::Documented,
        &["oleaut32.dll"],
        "SysFreeString",
        1,
        move |call| {
            let ptr = call.u64(0);
            if ptr >= 4 {
                if let Ok(heap) = s.heaps.process_heap() {
                    let _ = s.heaps.free(heap, (ptr - 4) as usize);
                }
            }
            call.set_return_u64(0);
        },
    );
}

fn locale_map_wide<H: Host>(state: &ProcessState<'_, H>, call: &mut ImportCall) {
    let flags = call.u64(1) as u32;
    let source = call.u64(2);
    let source_count = call.u64(3) as i32;
    let destination = call.u64(4);
    let capacity = call.u64(5) as usize;
    if source == 0 || source_count == 0 || source_count < -1 {
        state.set_last_error(ERROR_INVALID_PARAMETER);
        return call.set_return_u64(0);
    }
    let (mut units, includes_nul) = if source_count == -1 {
        match super::guest::read_wide(
            &FastMemory::new(state.host, &state.space),
            source as usize,
            32767,
        ) {
            Ok(value) => (value.encode_utf16().collect::<Vec<_>>(), true),
            Err(_) => {
                state.set_last_error(ERROR_NOACCESS);
                return call.set_return_u64(0);
            }
        }
    } else {
        let Some(bytes) = read_bytes(state, source, (source_count as usize).saturating_mul(2))
        else {
            state.set_last_error(ERROR_NOACCESS);
            return call.set_return_u64(0);
        };
        (
            bytes
                .chunks_exact(2)
                .map(|b| u16::from_le_bytes([b[0], b[1]]))
                .collect(),
            false,
        )
    };
    let sort_key = flags & 0x400 != 0;
    if !sort_key {
        // ASCII case-folding never changes the unit count (unlike full
        // Unicode casing, e.g. German sharp s), so it can map in place
        // and skip the UTF-16<->String round trip. FireMonkey's style
        // system does this call on a handful of short, almost always
        // ASCII, property names hundreds of thousands of times per
        // launch (style-object lookups), so this path is hot.
        if units.iter().all(|&unit| unit < 0x80) {
            if flags & 0x100 != 0 {
                for unit in units.iter_mut() {
                    *unit = u16::from((*unit as u8).to_ascii_lowercase());
                }
            } else if flags & 0x200 != 0 {
                for unit in units.iter_mut() {
                    *unit = u16::from((*unit as u8).to_ascii_uppercase());
                }
            }
        } else {
            let text = String::from_utf16_lossy(&units);
            units = if flags & 0x100 != 0 {
                text.to_lowercase().encode_utf16().collect()
            } else if flags & 0x200 != 0 {
                text.to_uppercase().encode_utf16().collect()
            } else {
                text.encode_utf16().collect()
            };
        }
        if includes_nul {
            units.push(0);
        }
    }
    let bytes: Vec<u8> = if sort_key {
        units
            .iter()
            .flat_map(|unit| [(*unit & 0xff) as u8, (*unit >> 8) as u8])
            .collect()
    } else {
        units.iter().flat_map(|unit| unit.to_le_bytes()).collect()
    };
    let required = if sort_key { bytes.len() } else { units.len() };
    if destination == 0 || capacity == 0 {
        return call.set_return_u64(required as u64);
    }
    if capacity < required {
        state.set_last_error(122);
        return call.set_return_u64(0);
    }
    if !write_bytes(state, destination, &bytes) {
        state.set_last_error(ERROR_NOACCESS);
        return call.set_return_u64(0);
    }
    state.set_last_error(0);
    call.set_return_u64(required as u64);
}

fn enum_calendar_info<H: Host>(state: &ProcessState<'_, H>, call: &mut ImportCall) {
    let callback = call.u64(0);
    let cal_type = call.u64(3) as u32;
    let value = match cal_type {
        0x0002 => "Gregorian Calendar",
        0x0003 => "1-9999",
        0x0004 => "A.D.",
        0x0005 => "M/d/yyyy",
        0x0006 => "dddd, MMMM d, yyyy",
        0x0007 => "MMMM d",
        0x0008 => "dddd",
        _ => {
            state.set_last_error(ERROR_INVALID_PARAMETER);
            return call.set_return_u64(0);
        }
    };
    let Some(heap) = state.heaps.process_heap().ok() else {
        state.set_last_error(ERROR_NOACCESS);
        return call.set_return_u64(0);
    };
    let bytes: Vec<u8> = value
        .encode_utf16()
        .chain(std::iter::once(0))
        .flat_map(u16::to_le_bytes)
        .collect();
    let Ok(buffer) = state.heaps.alloc(heap, bytes.len(), true) else {
        state.set_last_error(ERROR_NOACCESS);
        return call.set_return_u64(0);
    };
    if state.host.write(buffer, &bytes).is_err() {
        let _ = state.heaps.free(heap, buffer);
        state.set_last_error(ERROR_NOACCESS);
        return call.set_return_u64(0);
    }
    let result = super::window::call_guest(callback, &[buffer as u64]);
    let _ = state.heaps.free(heap, buffer);
    match result {
        Ok(value) => {
            state.set_last_error(0);
            call.set_return_u64(u64::from(value != 0));
        }
        Err(exit) => call.request_exit(exit),
    }
}

fn wide_char_to_multi_byte<H: Host>(state: &ProcessState<'_, H>, call: &mut ImportCall) {
    let code_page = call.u64(0) as u32;
    let flags = call.u64(1) as u32;
    let source = call.u64(2);
    let source_count = call.u64(3) as i32;
    let destination = call.u64(4);
    let capacity = call.u64(5) as usize;
    let used_default = call.u64(7);
    if source == 0 || (code_page != 0 && code_page != 1252 && code_page != 65001) {
        state.set_last_error(ERROR_INVALID_PARAMETER);
        return call.set_return_u64(0);
    }
    if code_page == 65001 && (call.u64(6) != 0 || used_default != 0) {
        state.set_last_error(ERROR_INVALID_PARAMETER);
        return call.set_return_u64(0);
    }
    let wide = if source_count == -1 {
        match super::guest::read_wide(state.host, source as usize, 32767) {
            Ok(value) => value,
            Err(_) => {
                state.set_last_error(ERROR_NOACCESS);
                return call.set_return_u64(0);
            }
        }
    } else if source_count > 0 {
        let Some(bytes) = read_bytes(state, source, (source_count as usize).saturating_mul(2))
        else {
            state.set_last_error(ERROR_NOACCESS);
            return call.set_return_u64(0);
        };
        let units: Vec<u16> = bytes
            .chunks_exact(2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
            .collect();
        String::from_utf16_lossy(&units)
    } else {
        state.set_last_error(ERROR_INVALID_PARAMETER);
        return call.set_return_u64(0);
    };
    let includes_nul = source_count == -1;
    let (mut bytes, used_substitution) = if code_page == 65001 {
        (wide.as_bytes().to_vec(), false)
    } else {
        let mut substituted = false;
        let bytes = wide
            .chars()
            .map(|ch| {
                if ch as u32 <= 0xff {
                    ch as u8
                } else {
                    substituted = true;
                    b'?'
                }
            })
            .collect();
        (bytes, substituted)
    };
    if includes_nul {
        bytes.push(0);
    }
    if used_default != 0 {
        let value = u32::from(used_substitution).to_le_bytes();
        if state.host.write(used_default as usize, &value).is_err() {
            state.set_last_error(ERROR_NOACCESS);
            return call.set_return_u64(0);
        }
    }
    if destination == 0 || capacity == 0 {
        return call.set_return_u64(bytes.len() as u64);
    }
    if capacity < bytes.len() {
        state.set_last_error(122);
        return call.set_return_u64(0);
    }
    if state.host.write(destination as usize, &bytes).is_err() {
        state.set_last_error(ERROR_NOACCESS);
        return call.set_return_u64(0);
    }
    state.set_last_error(0);
    let _ = flags;
    call.set_return_u64(bytes.len() as u64);
}

fn get_version_ex<H: Host>(state: &ProcessState<'_, H>, call: &mut ImportCall, wide: bool) {
    let ptr = call.u64(0);
    let Some(size_bytes) = read_bytes(state, ptr, 4) else {
        state.set_last_error(ERROR_INVALID_PARAMETER);
        return call.set_return_u64(0);
    };
    let size = u32_at(&size_bytes, 0) as usize;
    let (base_size, extended_size, service_pack_bytes) = if wide {
        (276, 284, 256)
    } else {
        (148, 156, 128)
    };
    if size != base_size && size != extended_size {
        state.set_last_error(ERROR_INVALID_PARAMETER);
        return call.set_return_u64(0);
    }
    let mut info = vec![0u8; size];
    info[0..4].copy_from_slice(&(size as u32).to_le_bytes());
    info[4..8].copy_from_slice(&10u32.to_le_bytes());
    info[8..12].copy_from_slice(&0u32.to_le_bytes());
    info[12..16].copy_from_slice(&19045u32.to_le_bytes());
    info[16..20].copy_from_slice(&2u32.to_le_bytes()); // VER_PLATFORM_WIN32_NT
    let _ = service_pack_bytes; // zeroed service pack string
    if size == extended_size {
        let ext = base_size;
        info[ext..ext + 2].copy_from_slice(&0u16.to_le_bytes());
        info[ext + 2..ext + 4].copy_from_slice(&0u16.to_le_bytes());
        info[ext + 4..ext + 6].copy_from_slice(&0u16.to_le_bytes());
        info[ext + 6] = 1; // VER_NT_WORKSTATION
        info[ext + 7] = 0;
    }
    match state.host.write(ptr as usize, &info) {
        Ok(()) => {
            state.set_last_error(0);
            call.set_return_u64(1);
        }
        Err(_) => {
            state.set_last_error(ERROR_NOACCESS);
            call.set_return_u64(0);
        }
    }
}

fn get_locale_info<H: Host>(state: &ProcessState<'_, H>, call: &mut ImportCall, wide: bool) {
    let locale_type = call.u64(1) as u32;
    let raw_type = locale_type & !0x0800_0000;
    let text = match raw_type {
        0x0001 => "0409",
        0x0002 => "English (United States)",
        0x0003 => "ENU",
        0x0004 => "English",
        0x0005 => "en-US",
        0x0006 => "United States",
        0x0007 => "USA",
        0x0008 => "US",
        0x005c => "en-US",
        _ => {
            state.set_last_error(ERROR_INVALID_PARAMETER);
            return call.set_return_u64(0);
        }
    };
    let buffer = call.u64(2);
    let capacity = call.u64(3) as usize;
    let required = text.chars().count() + 1;
    if buffer == 0 || capacity == 0 {
        call.set_return_u64(required as u64);
        return;
    }
    if capacity < required {
        state.set_last_error(122); // 122
        return call.set_return_u64(0);
    }
    let result = if wide {
        let bytes: Vec<u8> = text
            .encode_utf16()
            .chain(std::iter::once(0))
            .flat_map(u16::to_le_bytes)
            .collect();
        state.host.write(buffer as usize, &bytes)
    } else {
        let mut bytes = text.as_bytes().to_vec();
        bytes.push(0);
        state.host.write(buffer as usize, &bytes)
    };
    match result {
        Ok(()) => {
            state.set_last_error(0);
            call.set_return_u64(required as u64);
        }
        Err(_) => {
            state.set_last_error(ERROR_NOACCESS);
            call.set_return_u64(0);
        }
    }
}

fn get_thread_preferred_ui_languages<H: Host>(state: &ProcessState<'_, H>, call: &mut ImportCall) {
    let (count_ptr, size_ptr, buffer) = (call.u64(1), call.u64(2), call.u64(3));
    if count_ptr == 0 || size_ptr == 0 {
        state.set_last_error(ERROR_INVALID_PARAMETER);
        return call.set_return_u64(0);
    }
    if state
        .host
        .write(count_ptr as usize, &1u32.to_le_bytes())
        .is_err()
    {
        state.set_last_error(ERROR_NOACCESS);
        return call.set_return_u64(0);
    }
    let Some(capacity) = state.host_u32(size_ptr) else {
        state.set_last_error(ERROR_NOACCESS);
        return call.set_return_u64(0);
    };
    // MUI language lists are MULTI_SZ values, so en-US needs seven UTF-16 units.
    const LANGUAGE_LIST: [u16; 7] = [
        'e' as u16, 'n' as u16, '-' as u16, 'U' as u16, 'S' as u16, 0, 0,
    ];
    let required = LANGUAGE_LIST.len() as u32;
    if state
        .host
        .write(size_ptr as usize, &required.to_le_bytes())
        .is_err()
    {
        state.set_last_error(ERROR_NOACCESS);
        return call.set_return_u64(0);
    }
    if buffer != 0 {
        if capacity < required {
            state.set_last_error(122); // 122
            return call.set_return_u64(0);
        }
        let bytes: Vec<u8> = LANGUAGE_LIST
            .iter()
            .flat_map(|ch| ch.to_le_bytes())
            .collect();
        if state.host.write(buffer as usize, &bytes).is_err() {
            state.set_last_error(ERROR_NOACCESS);
            return call.set_return_u64(0);
        }
    }
    state.set_last_error(0);
    call.set_return_u64(1);
}

fn verify<H: Host>(state: &ProcessState<'_, H>, call: &mut ImportCall) {
    let ptr = call.u64(0);
    let type_mask = call.u64(1) as u32;
    let condition_mask = call.u64(2);
    // OSVERSIONINFOEXW is 284 bytes on both 32-bit and 64-bit Windows.
    let Some(bytes) = read_bytes(state, ptr, 284) else {
        return fail(state, call, ERROR_INVALID_PARAMETER);
    };
    if u32_at(&bytes, 0) != 284 {
        return fail(state, call, ERROR_INVALID_PARAMETER);
    }

    let requested = [
        u32_at(&bytes, 8),
        u32_at(&bytes, 4),
        u32_at(&bytes, 12),
        u32_at(&bytes, 16),
        u32::from(u16::from_le_bytes(bytes[278..280].try_into().unwrap())),
        u32::from(u16::from_le_bytes(bytes[276..278].try_into().unwrap())),
        u32::from(u16::from_le_bytes(bytes[280..282].try_into().unwrap())),
        u32::from(bytes[282]),
    ];
    let masks = [
        VER_MINORVERSION,
        VER_MAJORVERSION,
        VER_BUILDNUMBER,
        VER_PLATFORMID,
        VER_SP_MINORVERSION,
        VER_SPMAJOR,
        VER_SUITENAME,
        VER_PRODUCT_TYPE,
    ];
    for (i, bit) in masks.into_iter().enumerate() {
        if type_mask & bit == 0 {
            continue;
        }
        let condition = ((condition_mask >> (i * 3)) & 7) as u32;
        let current = GUEST_VERSION[i];
        let wanted = requested[i];
        let matches = match condition {
            1 => current == wanted,
            2 => current > wanted,
            3 => current >= wanted,
            4 => current < wanted,
            5 => current <= wanted,
            6 if i == 6 => current & wanted == wanted,
            7 if i == 6 => current & wanted != 0,
            _ => return fail(state, call, ERROR_INVALID_PARAMETER),
        };
        if !matches {
            return fail(state, call, ERROR_OLD_WIN_VERSION);
        }
    }
    state.set_last_error(0);
    call.set_return_u64(1);
}

fn fail<H: Host>(state: &ProcessState<'_, H>, call: &mut ImportCall, code: u32) {
    state.set_last_error(code);
    call.set_return_u64(0);
}
