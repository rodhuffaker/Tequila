//! Small shell path services used by applications.
use super::guest::{read_ansi, read_wide};
use super::state::ProcessState;
use crate::{evidence::Evidence, registry::Registry};
use std::process::{Command, Stdio};
use std::sync::Arc;
use tequila_abi::ImportCall;
use tequila_host::Host;

const S_OK: u64 = 0;
const E_INVALIDARG: u64 = 0x8007_0057;
const E_POINTER: u64 = 0x8000_4003;

/// `ShellExecute` returns an `HINSTANCE` that is > 32 on success.
const SHELL_EXECUTE_OK: u64 = 33;

/// Opens a URL (or `mailto:` etc.) with the host's default handler via
/// `xdg-open`. RootsMagic calls `ShellExecuteW("open", "https://...")` to
/// send the user to the FamilySearch sign-in page; it meanwhile listens on a
/// local socket for the OAuth redirect (handled by `winsock`). Launching the
/// real host browser lets that whole flow complete. Non-URL targets (e.g. a
/// local document path, which would be a guest `C:\...` path we cannot map
/// here) are accepted as a no-op success so the caller still proceeds.
fn shell_execute<H: Host>(s: &ProcessState<'_, H>, c: &mut ImportCall, wide: bool) {
    let file_ptr = c.u64(2) as usize;
    let file = if file_ptr == 0 {
        String::new()
    } else if wide {
        read_wide(s.host, file_ptr, 4096).unwrap_or_default()
    } else {
        read_ansi(s.host, file_ptr, 4096).unwrap_or_default()
    };
    let target = file.trim();
    let shell_trace = std::env::var_os("TEQUILA_SHELL_TRACE").is_some();
    let scheme = target.split_once(':').map_or("none", |(scheme, _)| scheme);
    let host = ["https://", "http://"]
        .iter()
        .find_map(|prefix| target.strip_prefix(prefix))
        .map(|rest| rest.split(['/', '?', '#']).next().unwrap_or(rest))
        .unwrap_or("none");
    if s.env_get("TEQUILA_WINSOCK_TRACE").is_some()
        || std::env::var_os("TEQUILA_WINSOCK_TRACE").is_some()
    {
        eprintln!("SHELL-EXECUTE target={target:?}");
    }
    let is_url = [
        "http://", "https://", "mailto:", "ftp://", "ftps://", "file://",
    ]
    .iter()
    .any(|scheme| {
        target.len() >= scheme.len() && target[..scheme.len()].eq_ignore_ascii_case(scheme)
    });
    if shell_trace {
        eprintln!("SHELL-EXECUTE scheme={scheme} host={host} is_url={is_url}");
    }
    if is_url {
        match Command::new("xdg-open")
            .arg(target)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(mut child) => {
                if shell_trace {
                    eprintln!("SHELL-EXECUTE-RESULT host={host} spawn=ok");
                }
                // `xdg-open` is a short-lived dispatcher. It may fail after
                // spawning (for example, when the desktop has no handler for
                // the URL scheme), so report that failure instead of silently
                // claiming the URL was opened.
                std::thread::spawn(move || {
                    if let Ok(status) = child.wait() {
                        if !status.success() {
                            eprintln!("tequila: xdg-open exited with {status}");
                        }
                    }
                });
            }
            Err(error) => {
                eprintln!("tequila: could not start xdg-open: {error}");
                if shell_trace {
                    eprintln!("SHELL-EXECUTE-RESULT host={host} spawn=error");
                }
                c.set_return_u64(31); // ShellExecute failure: no association
                return;
            }
        }
    }
    // Whether or not we launched anything, report success (> 32) so the guest
    // continues its flow (e.g. begins waiting on its redirect listener).
    c.set_return_u64(SHELL_EXECUTE_OK);
}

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

    // ShellExecuteW/A: launch URLs in the host browser (see `shell_execute`).
    let state = s.clone();
    r.register(
        "SHELL.EXECUTE.W",
        Evidence::Inferred,
        &["shell32.dll"],
        "ShellExecuteW",
        6,
        move |c| shell_execute(&state, c, true),
    );
    let state = s.clone();
    r.register(
        "SHELL.EXECUTE.A",
        Evidence::Inferred,
        &["shell32.dll"],
        "ShellExecuteA",
        6,
        move |c| shell_execute(&state, c, false),
    );
}
