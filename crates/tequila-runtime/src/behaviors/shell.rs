//! Small shell path services used by applications.
use super::state::ProcessState;
use crate::{evidence::Evidence, registry::Registry};
use std::sync::Arc;
use tequila_abi::ImportCall;
use tequila_host::Host;

const S_OK: u64 = 0;
const E_INVALIDARG: u64 = 0x8007_0057;
const E_POINTER: u64 = 0x8000_4003;

fn get_folder<H: Host>(s: &ProcessState<'_, H>, c: &mut ImportCall) {
    let out = c.u64(4) as usize;
    if out == 0 {
        c.set_return_u64(E_POINTER);
        return;
    }
    let path = match c.u64(1) as u32 & 0xff {
        5 => s.cwd.lock().expect("cwd mutex").to_windows(),
        // The 64-bit RootsMagic 12 installation reads its bundled PlaceDB
        // from the shared common-files directory. CSIDL_PROGRAM_FILES* and
        // CSIDL_PROGRAM_FILES_COMMON* are common lookup paths for apps that
        // install data alongside their binaries.
        0x26 => "C:\\Program Files".to_owned(),
        0x2a => "C:\\Program Files (x86)".to_owned(),
        0x2b => "C:\\Program Files\\Common Files".to_owned(),
        0x2c => "C:\\Program Files (x86)\\Common Files".to_owned(),
        // CSIDL_COMMON_APPDATA: RootsMagic keeps its registration record in
        // ProgramData\RootsMagic\Version N\RootsMagicApp.xml.
        0x23 => "C:\\ProgramData".to_owned(),
        0x1a | 0x1c => {
            let env_name = if c.u64(1) as u32 & 0xff == 0x1a {
                "APPDATA"
            } else {
                "LOCALAPPDATA"
            };
            if let Some(path) = s.env_get(env_name).filter(|path| !path.is_empty()) {
                path
            } else {
                let profile = s
                    .namespace
                    .drive_root('C')
                    .and_then(|root| s.host.list_dir(&root.join("users")).ok())
                    .and_then(|users| {
                        users
                            .into_iter()
                            .find(|name| !name.eq_ignore_ascii_case("Public"))
                    });
                let Some(profile) = profile else {
                    c.set_return_u64(E_INVALIDARG);
                    return;
                };
                let leaf = if c.u64(1) as u32 & 0xff == 0x1a {
                    "Roaming"
                } else {
                    "Local"
                };
                format!("C:\\users\\{profile}\\AppData\\{leaf}")
            }
        }
        _ => {
            c.set_return_u64(E_INVALIDARG);
            return;
        }
    };
    let mut bytes: Vec<u8> = path.encode_utf16().flat_map(u16::to_le_bytes).collect();
    bytes.extend([0, 0]);
    if s.host.write(out, &bytes).is_err() {
        c.set_return_u64(E_POINTER);
        return;
    }
    c.set_return_u64(S_OK);
}

pub(super) fn register<'h, H: Host + Sync>(r: &mut Registry<'h>, s: &Arc<ProcessState<'h, H>>) {
    let state = s.clone();
    r.register(
        "SHELL.FOLDER.PATH",
        Evidence::Inferred,
        &["shell32.dll", "shfolder.dll"],
        "SHGetFolderPathW",
        5,
        move |c| get_folder(&state, c),
    );

    // ShellAboutW shows a cosmetic modal dialog. Tequila has no native
    // dialog for it yet; report success so callers can continue normally.
    r.register(
        "SHELL.ABOUT",
        Evidence::Inferred,
        &["shell32.dll"],
        "ShellAboutW",
        4,
        |c| c.set_return_u64(1),
    );
}
