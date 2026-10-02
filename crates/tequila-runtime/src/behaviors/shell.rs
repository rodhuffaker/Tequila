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
    // CSIDL_PERSONAL (My Documents): Tequila maps it to the guest process's
    // current directory, the only per-user folder with a defined mapping.
    if c.u64(1) as u32 & 0xff != 5 {
        c.set_return_u64(E_INVALIDARG);
        return;
    }
    let out = c.u64(4) as usize;
    if out == 0 {
        c.set_return_u64(E_POINTER);
        return;
    }
    let path = s.cwd.lock().expect("cwd mutex").to_windows();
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
        &["shell32.dll"],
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
