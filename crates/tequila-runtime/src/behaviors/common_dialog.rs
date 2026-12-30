//! Common-file dialogs and printer queries.
use super::state::ProcessState;
use crate::{evidence::Evidence, guest_thread, registry::Registry};
use std::sync::Arc;
use tequila_host::Host;

const CP1252_HIGH: [char; 32] = [
    '\u{20ac}', '\u{0081}', '\u{201a}', '\u{0192}', '\u{201e}', '\u{2026}', '\u{2020}', '\u{2021}',
    '\u{02c6}', '\u{2030}', '\u{0160}', '\u{2039}', '\u{0152}', '\u{008d}', '\u{017d}', '\u{008f}',
    '\u{0090}', '\u{2018}', '\u{2019}', '\u{201c}', '\u{201d}', '\u{2022}', '\u{2013}', '\u{2014}',
    '\u{02dc}', '\u{2122}', '\u{0161}', '\u{203a}', '\u{0153}', '\u{009d}', '\u{017e}', '\u{0178}',
];

fn path_offsets(path: &str, wide: bool) -> (u16, u16) {
    let filename_byte = path
        .char_indices()
        .filter(|(_, c)| *c == '\\' || *c == '/')
        .map(|(i, c)| i + c.len_utf8())
        .last()
        .unwrap_or(0);
    let extension_byte = path
        .rfind('.')
        .filter(|dot| *dot >= filename_byte)
        .map(|dot| dot + 1)
        .unwrap_or(path.len());
    let units = |prefix: &str| {
        if wide {
            prefix.encode_utf16().count()
        } else {
            prefix.chars().count()
        }
    };
    (
        u16::try_from(units(&path[..filename_byte])).unwrap_or(0),
        if extension_byte == path.len() && !path[filename_byte..].contains('.') {
            0
        } else {
            u16::try_from(units(&path[..extension_byte])).unwrap_or(0)
        },
    )
}

fn encode_dialog_text(text: &str, wide: bool) -> Vec<u8> {
    if wide {
        text.encode_utf16()
            .flat_map(u16::to_le_bytes)
            .chain([0, 0])
            .collect()
    } else {
        text.chars().map(encode_cp1252).chain([0]).collect()
    }
}

fn encode_cp1252(c: char) -> u8 {
    let scalar = c as u32;
    if scalar <= 0x7f || (0xa0..=0xff).contains(&scalar) {
        return scalar as u8;
    }
    CP1252_HIGH
        .iter()
        .position(|mapped| *mapped == c)
        .map(|index| index as u8 + 0x80)
        .unwrap_or(b'?')
}

fn decode_cp1252_byte(byte: u8) -> char {
    if (0x80..=0x9f).contains(&byte) {
        CP1252_HIGH[(byte - 0x80) as usize]
    } else {
        char::from(byte)
    }
}

fn read_dialog_ansi<H: tequila_host::HostMemory>(
    host: &H,
    address: usize,
    max_chars: usize,
) -> Result<String, super::guest::StringError> {
    super::guest::read_ansi(host, address, max_chars)
        .map(|text| text.chars().map(|c| decode_cp1252_byte(c as u8)).collect())
}

#[cfg(test)]
mod tests {
    use super::{path_offsets, read_filters};
    use tequila_host::{HostMemory, Protection};
    use tequila_host_linux::LinuxHost;

    #[test]
    fn filter_input_is_bounded_and_rejects_unreadable_or_incomplete_pairs() {
        let host = LinuxHost::new();
        // Reserve a second page and leave it at `reserve`'s default
        // PROT_NONE so the "final terminator lands in an unmapped page"
        // case below is guaranteed by this test's own mapping, not by
        // chance: a bare one-page reservation left its neighbor's
        // mapped-ness up to whatever the kernel happened to place
        // next, and other tests' own concurrent `reserve` calls (no
        // guard page of their own either) land page-adjacent to this
        // one often enough in practice to flake this assertion.
        let base = host.reserve(8192, None).unwrap();
        host.protect(base, 4096, Protection::READ_WRITE).unwrap();
        host.write(base + 4096 - 7, b"Text\0*\0").unwrap();
        // The final list terminator would be in an unmapped page.
        assert!(read_filters(&host, base + 4096 - 7, false).is_err());
        host.write(base, b"Text\0\0").unwrap();
        assert!(read_filters(&host, base, false).is_err());
        assert_eq!(read_filters(&host, 0, true).unwrap(), []);
        unsafe {
            host.release(base, 8192).unwrap();
        }
    }

    #[test]
    fn selected_path_offsets_are_tchar_indices() {
        assert_eq!(path_offsets(r"C:\docs\sample.rtf", true), (8, 15));
        assert_eq!(path_offsets("/tmp/é.txt", true), (5, 7));
        assert_eq!(path_offsets("plain", false), (0, 0));
    }
}

// Bound both the total input and each string; never scan arbitrary guest memory.
fn read_filters<H: tequila_host::HostMemory>(
    host: &H,
    mut address: usize,
    wide: bool,
) -> Result<Vec<tequila_host::FileDialogFilter>, ()> {
    let mut filters = Vec::new();
    if address == 0 {
        return Ok(filters);
    }
    let unit = if wide { 2 } else { 1 };
    let mut remaining = 32768;
    loop {
        let mut pair = Vec::new();
        for _ in 0..2 {
            let text = if wide {
                super::guest::read_wide(host, address, remaining)
            } else {
                read_dialog_ansi(host, address, remaining)
            }
            .map_err(|_| ())?;
            let count = if wide {
                text.encode_utf16().count()
            } else {
                text.chars().count()
            } + 1;
            remaining = remaining.checked_sub(count).ok_or(())?;
            address = address.checked_add(count * unit).ok_or(())?;
            if pair.is_empty() && text.is_empty() {
                return Ok(filters);
            }
            if text.is_empty() {
                return Err(());
            }
            pair.push(text);
        }
        filters.push(tequila_host::FileDialogFilter {
            name: pair.remove(0),
            patterns: pair.remove(0).split(';').map(str::to_owned).collect(),
        });
    }
}

fn read_custom_filter<H: tequila_host::HostMemory>(
    host: &H,
    address: usize,
    capacity: usize,
    wide: bool,
) -> Result<Option<tequila_host::FileDialogFilter>, ()> {
    if address == 0 || capacity == 0 {
        return Ok(None);
    }
    let capacity = capacity.min(32768);
    let decode = |ptr, max| {
        if wide {
            super::guest::read_wide(host, ptr, max).map_err(|_| ())
        } else {
            read_dialog_ansi(host, ptr, max).map_err(|_| ())
        }
    };
    let name = decode(address, capacity)?;
    if name.is_empty() {
        return Ok(None);
    }
    let unit = if wide { 2 } else { 1 };
    let name_units = if wide {
        name.encode_utf16().count()
    } else {
        name.chars().count()
    };
    let pattern_ptr = address.checked_add((name_units + 1) * unit).ok_or(())?;
    let remaining = capacity.checked_sub(name_units + 1).ok_or(())?;
    if remaining == 0 {
        return Err(());
    }
    let pattern = decode(pattern_ptr, remaining)?;
    Ok(Some(tequila_host::FileDialogFilter {
        name,
        patterns: if pattern.is_empty() {
            vec!["*.*".to_string()]
        } else {
            pattern.split(';').map(str::to_owned).collect()
        },
    }))
}

fn write_custom_pattern<H: tequila_host::HostMemory>(
    host: &H,
    address: usize,
    capacity: usize,
    wide: bool,
    name: &str,
    pattern: &str,
) -> Result<(), ()> {
    let capacity = capacity.min(32768);
    let unit = if wide { 2 } else { 1 };
    let name_units = if wide {
        name.encode_utf16().count()
    } else {
        name.chars().count()
    };
    let used = name_units.checked_add(1).ok_or(())?;
    let available = capacity.checked_sub(used).ok_or(())?;
    if available == 0 {
        return Ok(());
    }
    let encoded = if wide {
        pattern.encode_utf16().collect::<Vec<_>>()
    } else {
        pattern
            .chars()
            .map(|c| u16::from(encode_cp1252(c)))
            .collect()
    };
    let count = encoded.len().min(available.saturating_sub(1));
    let mut bytes = Vec::with_capacity((count + 1) * unit);
    if wide {
        bytes.extend(encoded[..count].iter().flat_map(|c| c.to_le_bytes()));
        bytes.extend([0, 0]);
    } else {
        bytes.extend(encoded[..count].iter().map(|c| *c as u8));
        bytes.push(0);
    }
    let pattern_address = address
        .checked_add(used.checked_mul(unit).ok_or(())?)
        .ok_or(())?;
    host.write(pattern_address, &bytes).map_err(|_| ())
}

/// Cached gate for the file-dialog diagnostics (`TEQUILA_FILE_DIALOG_TRACE`).
/// These lines log the resolved open/save paths, which RootsMagic exercises
/// for every database open, import, export and media attach; they printed
/// unconditionally before, adding stderr noise (and echoing the user's file
/// paths) on every such dialog. Silent now unless the switch is set.
fn file_dialog_trace<H: Host + Sync>(state: &ProcessState<'_, H>) -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| {
        std::env::var_os("TEQUILA_FILE_DIALOG_TRACE").is_some()
            || state
                .env_get("TEQUILA_FILE_DIALOG_TRACE")
                .is_some_and(|value| {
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
    registry.register(
        "DIALOG.ERROR",
        Evidence::Documented,
        &["comdlg32.dll"],
        "CommDlgExtendedError",
        0,
        |call| call.set_return_u64(u64::from(guest_thread::common_dialog_error())),
    );
    for name in ["PrintDlgA", "PrintDlgW"] {
        let s = state.clone();
        registry.register(
            "PRINTER.DIALOG",
            Evidence::Documented,
            &["comdlg32.dll"],
            name,
            1,
            move |call| {
                // PRINTDLG has the same 120-byte layout for A and W on Win64.
                // Read the size first so a short, invalid structure need not be read in full.
                let ptr = call.u64(0) as usize;
                let mut size = [0; 4];
                let mut bytes = [0; 120];
                let error = if s.host.read(ptr, &mut size).is_err() {
                    2 // CDERR_INITIALIZATION: Tequila's invalid-pointer policy.
                } else if u32::from_le_bytes(size) != 120 {
                    1 // CDERR_STRUCTSIZE
                } else if s.host.read(ptr, &mut bytes).is_err() {
                    2
                } else if u32::from_le_bytes(bytes[40..44].try_into().unwrap()) & 0x400 != 0 {
                    if bytes[16..32].iter().any(|b| *b != 0) {
                        0x1003 // PDERR_RETDEFFAILURE
                    } else {
                        0x1008 // PDERR_NODEFAULTPRN
                    }
                } else {
                    0x1007 // PDERR_NODEVICES
                };
                guest_thread::set_common_dialog_error(error);
                call.set_return_u64(0);
            },
        );
    }
    // File dialog selection is mediated by the host. Backends without a
    // picker return None, preserving the usual cancellation behavior.
    for (name, save, wide) in [
        ("GetOpenFileNameA", false, false),
        ("GetOpenFileNameW", false, true),
        ("GetSaveFileNameA", true, false),
        ("GetSaveFileNameW", true, true),
    ] {
        let s = state.clone();
        registry.register(
            "FILE.DIALOG",
            Evidence::Inferred,
            &["comdlg32.dll"],
            name,
            1,
            move |call| {
                let ptr = call.u64(0) as usize;
                if file_dialog_trace(&s) {
                    eprintln!("FILE-DIALOG call api={name} ptr={ptr:#x}");
                }
                let mut size = [0; 4];
                let error = if ptr == 0 || s.host.read(ptr, &mut size).is_err() {
                    2
                } else if u32::from_le_bytes(size) < 152 {
                    1
                } else {
                    0
                };
                if error != 0 {
                    if file_dialog_trace(&s) {
                        eprintln!("FILE-DIALOG invalid api={name} ptr={ptr:#x} error={error}");
                    }
                    guest_thread::set_common_dialog_error(error);
                    call.set_return_u64(0);
                    return;
                }

                let mut bytes = [0u8; 152];
                if s.host.read(ptr, &mut bytes).is_err() {
                    if file_dialog_trace(&s) {
                        eprintln!("FILE-DIALOG invalid api={name} ptr={ptr:#x} error=2 stage=structure_read");
                    }
                    guest_thread::set_common_dialog_error(2);
                    call.set_return_u64(0);
                    return;
                }
                let read_ptr = |offset: usize| {
                    u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap()) as usize
                };
                // OPENFILENAME is 152 bytes on Win64. Pointer and scalar offsets
                // follow the public structure layout shared by A and W variants.
                let initial_path = read_ptr(80); // lpstrInitialDir
                let initial_name = read_ptr(48); // lpstrFile
                let title = read_ptr(88); // lpstrTitle
                let flags = u32::from_le_bytes(bytes[96..100].try_into().unwrap());
                let decode = |address| {
                    if address == 0 {
                        None
                    } else if wide {
                        super::guest::read_wide(s.host, address, 32767).ok()
                    } else {
                        read_dialog_ansi(s.host, address, 32767).ok()
                    }
                };
                let default_extension = decode(read_ptr(104));
                let Ok(mut filters) = read_filters(s.host, read_ptr(24), wide) else {
                    guest_thread::set_common_dialog_error(2);
                    call.set_return_u64(0);
                    return;
                };
                let custom_ptr = read_ptr(32);
                let custom_capacity =
                    u32::from_le_bytes(bytes[40..44].try_into().unwrap()) as usize;
                let custom_filter =
                    match read_custom_filter(s.host, custom_ptr, custom_capacity, wide) {
                        Ok(filter) => filter,
                        Err(()) => {
                            guest_thread::set_common_dialog_error(2);
                            call.set_return_u64(0);
                            return;
                        }
                    };
                let index = u32::from_le_bytes(bytes[44..48].try_into().unwrap());
                let guest_filter_count = filters.len();
                if let Some(custom) = custom_filter.clone() {
                    filters.insert(0, custom);
                }
                let filter_index = if custom_filter.is_some() && index == 0 {
                    1
                } else if custom_filter.is_some() {
                    if index as usize > guest_filter_count {
                        if guest_filter_count == 0 {
                            1
                        } else {
                            2
                        }
                    } else {
                        index.saturating_add(1)
                    }
                } else if filters.is_empty() {
                    0
                } else if index == 0 || index as usize > guest_filter_count {
                    1
                } else {
                    index
                };
                let decoded_initial_path = decode(initial_path);
                let cwd = s.cwd.lock().expect("cwd mutex").clone();
                let resolved_initial_path = decoded_initial_path.as_deref().and_then(|name| {
                    let tequila_fs::Parsed::Path(path) = tequila_fs::parse(name, &cwd).ok()?
                    else {
                        return None;
                    };
                    tequila_fs::resolve(&s.namespace, s.host, &path)
                        .ok()
                        .map(|p| p.host)
                });
                if file_dialog_trace(&s) {
                    eprintln!(
                        "FILE-DIALOG enter api={name} ptr={ptr:#x} size={} flags={flags:#010x} filter_index={index} initial_dir={:?} initial_file={:?} title={:?} default_ext={:?} filters={:?} initial_dir_host={:?}",
                        u32::from_le_bytes(size),
                        decoded_initial_path,
                        decode(initial_name),
                        decode(title),
                        default_extension,
                        filters,
                        resolved_initial_path,
                    );
                }
                let request = tequila_host::FileDialogRequest {
                    filters,
                    filter_index,
                    save,
                    initial_path: resolved_initial_path,
                    initial_name: decode(initial_name)
                        .map(|name| name.rsplit(['\\', '/']).next().unwrap_or("").to_string()),
                    title: decode(title),
                };
                let Some(selection) = s.host.pick_file(&request) else {
                    if file_dialog_trace(&s) {
                        eprintln!("FILE-DIALOG picker_return api={name} outcome=cancel_or_backend_failure");
                    }
                    guest_thread::set_common_dialog_error(0);
                    call.set_return_u64(0);
                    return;
                };
                let selected_host = selection.path;
                if file_dialog_trace(&s) {
                    eprintln!(
                        "FILE-DIALOG picker_return api={name} outcome=selected path={:?} filter_index={}",
                        selected_host,
                        selection.filter_index,
                    );
                }
                if selection.filter_index as usize > request.filters.len()
                    || (!request.filters.is_empty() && selection.filter_index == 0)
                {
                    guest_thread::set_common_dialog_error(2);
                    call.set_return_u64(0);
                    return;
                }
                let Some(mut selected) = s.namespace.windows_path(&selected_host) else {
                    if file_dialog_trace(&s) {
                        eprintln!(
                            "FILE-DIALOG invalid api={name} error=0x3002 stage=host_path_to_windows path={selected_host:?}"
                        );
                    }
                    guest_thread::set_common_dialog_error(0x3002); // FNERR_INVALIDFILENAME
                    call.set_return_u64(0);
                    return;
                };
                if file_dialog_trace(&s) {
                    eprintln!("FILE-DIALOG mapped api={name} guest_path={selected:?}");
                }
                if save {
                    if let Some(ext) = default_extension.as_deref().filter(|ext| !ext.is_empty()) {
                        let file_name = selected.rsplit(['\\', '/']).next().unwrap_or("");
                        if !file_name.contains('.') {
                            selected.push('.');
                            selected.push_str(ext);
                        } else {
                            // The user supplied their own extension. Windows sets
                            // OFN_EXTENSIONDIFFERENT when it does not match the
                            // default (case-insensitive), so a caller can warn.
                            let actual = file_name.rsplit('.').next().unwrap_or("");
                            let mut flags = u32::from_le_bytes(bytes[96..100].try_into().unwrap());
                            if actual.eq_ignore_ascii_case(ext) {
                                flags &= !0x0000_0400; // clear OFN_EXTENSIONDIFFERENT
                            } else {
                                flags |= 0x0000_0400;
                            }
                            if s.host.write(ptr + 96, &flags.to_le_bytes()).is_err() {
                                guest_thread::set_common_dialog_error(2);
                                call.set_return_u64(0);
                                return;
                            }
                        }
                    }
                }
                if save && u32::from_le_bytes(bytes[96..100].try_into().unwrap()) & 0x2 != 0 {
                    // Zenity confirms the literal picker path, not a suffix we
                    // append afterward (or a case-insensitive Windows match).
                    // Resolve the actual guest destination before allowing a
                    // write to an already-existing but unchecked host file.
                    let cwd = s.cwd.lock().expect("cwd mutex").clone();
                    let resolution = tequila_fs::parse(&selected, &cwd).ok().and_then(|p| {
                        if let tequila_fs::Parsed::Path(path) = p {
                            Some(tequila_fs::resolve(&s.namespace, s.host, &path))
                        } else {
                            None
                        }
                    });
                    match resolution {
                        Some(Ok(resolution)) => {
                            if resolution.existing.is_some()
                                && resolution.host != selected_host
                                && !s.host.confirm_overwrite(&resolution.host)
                            {
                                guest_thread::set_common_dialog_error(0);
                                call.set_return_u64(0);
                                return;
                            }
                        }
                        // The guest's later CreateFile reports the missing parent.
                        // No destination exists to overwrite in this case.
                        Some(Err(tequila_fs::ResolveError::PathNotFound)) => {}
                        _ => {
                            guest_thread::set_common_dialog_error(0x3002); // FNERR_INVALIDFILENAME
                            call.set_return_u64(0);
                            return;
                        }
                    }
                }
                let file_ptr = read_ptr(48);
                let file_capacity = u32::from_le_bytes(bytes[56..60].try_into().unwrap()) as usize;
                let Some(file_ptr) = (file_ptr != 0).then_some(file_ptr) else {
                    guest_thread::set_common_dialog_error(2);
                    call.set_return_u64(0);
                    return;
                };
                let offsets = path_offsets(&selected, wide);
                let encoded = encode_dialog_text(&selected, wide);
                let required = if wide {
                    encoded.len() / 2
                } else {
                    encoded.len()
                };
                if file_capacity == 0 || required > file_capacity {
                    // OPENFILENAME reports the required TCHAR count in the
                    // first WORD when the output buffer is too small.
                    let writable_bytes = file_capacity.saturating_mul(if wide { 2 } else { 1 });
                    if writable_bytes >= 2 {
                        let count = u16::try_from(required).unwrap_or(u16::MAX);
                        if s.host.write(file_ptr, &count.to_le_bytes()).is_err() {
                            guest_thread::set_common_dialog_error(2);
                            call.set_return_u64(0);
                            return;
                        }
                    }
                    guest_thread::set_common_dialog_error(0x3003);
                    call.set_return_u64(0);
                    return;
                }
                // OPENFILENAME can return the leaf name separately from the
                // full path. This buffer is optional, and its size is in
                // TCHARs (bytes for A, UTF-16 units for W).
                let file_title_ptr = read_ptr(64);
                let file_title_capacity =
                    u32::from_le_bytes(bytes[72..76].try_into().unwrap()) as usize;
                if file_title_ptr != 0 && file_title_capacity != 0 {
                    let file_title = selected.rsplit(['\\', '/']).next().unwrap_or("");
                    let encoded_title = encode_dialog_text(file_title, wide);
                    let title_required = if wide {
                        encoded_title.len() / 2
                    } else {
                        encoded_title.len()
                    };
                    // The title buffer is auxiliary. Avoid an out-of-bounds
                    // guest write if the caller provided too little space.
                    if title_required <= file_title_capacity
                        && s.host.write(file_title_ptr, &encoded_title).is_err()
                    {
                        guest_thread::set_common_dialog_error(2);
                        call.set_return_u64(0);
                        return;
                    }
                }
                let guest_filter_index = if custom_filter.is_some() {
                    if selection.filter_index == 1 {
                        0
                    } else {
                        selection.filter_index - 1
                    }
                } else {
                    selection.filter_index
                };
                if let Some(custom) = custom_filter.as_ref() {
                    let selected_filter = &request.filters[selection.filter_index as usize - 1];
                    if write_custom_pattern(
                        s.host,
                        custom_ptr,
                        custom_capacity,
                        wide,
                        &custom.name,
                        &selected_filter.patterns.join(";"),
                    )
                    .is_err()
                    {
                        guest_thread::set_common_dialog_error(2);
                        call.set_return_u64(0);
                        return;
                    }
                }
                if s.host
                    .write(ptr + 44, &guest_filter_index.to_le_bytes())
                    .is_err()
                    || s.host.write(file_ptr, &encoded).is_err()
                    || s.host.write(ptr + 100, &offsets.0.to_le_bytes()).is_err()
                    || s.host.write(ptr + 102, &offsets.1.to_le_bytes()).is_err()
                {
                    guest_thread::set_common_dialog_error(2);
                    call.set_return_u64(0);
                    return;
                }
                guest_thread::set_common_dialog_error(0);
                call.set_return_u64(1);
            },
        );
    }
}
