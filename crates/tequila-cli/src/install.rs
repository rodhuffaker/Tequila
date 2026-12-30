//! `tequila install` (development plan Phase 18, "Application Installation
//! Model"): give an installer its own Tequila-owned `drive_c`, independent
//! of any pre-existing Wine prefix, instead of requiring one to already
//! exist the way `tequila run` alone does (see `default_c_drive` in
//! `run.rs`, which only ever *finds* a `drive_c`, never creates one).
//!
//! This is a first, deliberately scoped slice of that phase: it durably
//! captures the installer's *file* writes under a logical application
//! name, and records minimal compatibility metadata (a manifest). It does
//! **not** capture registry state or COM registrations — `tequila-registry`
//! has no persistence at all today (every `tequila run` starts a fresh,
//! in-memory registry and discards it on exit), so anything an installer
//! writes to HKLM/HKCU is lost here exactly as it already is for a plain
//! `tequila run`. Giving the registry a durable, per-application backing
//! store is a real, separate, larger piece of this phase, intentionally
//! left for later rather than attempted alongside this file-focused slice.

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

const EXIT_USAGE: i32 = 2;
const EXIT_NOT_FOUND: i32 = 127;

/// Where Tequila keeps its own application directories, independent of any
/// Wine installation: `$XDG_DATA_HOME/tequila/apps`, or
/// `$HOME/.local/share/tequila/apps` if that is unset.
pub(crate) fn apps_root() -> PathBuf {
    if let Ok(xdg) = std::env::var("XDG_DATA_HOME") {
        if !xdg.is_empty() {
            return PathBuf::from(xdg).join("tequila").join("apps");
        }
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
    PathBuf::from(home).join(".local/share/tequila/apps")
}

/// The host account name a fresh application's `users\<name>` directory is
/// created under, matching the convention real Wine prefixes already use
/// (see `map_wine_documents` in `run.rs`).
fn host_username() -> String {
    std::env::var("USER").unwrap_or_else(|_| "user".into())
}

/// Creates the minimal `C:` layout a Windows installer expects to find —
/// independent of any pre-existing Wine prefix, since Tequila owns this
/// one rather than borrowing someone else's.
fn create_drive_c_skeleton(drive_c: &std::path::Path) -> std::io::Result<()> {
    let user = host_username();
    for rel in [
        "Program Files".to_string(),
        "Program Files (x86)".to_string(),
        "Windows/System32".to_string(),
        "Windows/SysWOW64".to_string(),
        "ProgramData".to_string(),
        format!("users/{user}/AppData/Roaming"),
        format!("users/{user}/AppData/Local"),
        format!("users/{user}/Documents"),
        format!("users/{user}/Desktop"),
        "users/Public".to_string(),
    ] {
        std::fs::create_dir_all(drive_c.join(rel))?;
    }
    Ok(())
}

/// Minimal compatibility metadata for the application: enough to identify
/// what was installed and when, per the development plan's "compatibility
/// metadata" leaf in Phase 18's conceptual model. Plain `key=value` lines,
/// not a structured format: `tequila-cli` has no serialization dependency
/// today and this doesn't need one yet.
fn write_manifest(
    app_dir: &std::path::Path,
    name: &str,
    installer: &std::path::Path,
) -> std::io::Result<()> {
    let created = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let manifest = format!(
        "name={name}\ninstaller={}\ncreated={created}\n",
        installer.display()
    );
    std::fs::write(app_dir.join("tequila-app.manifest"), manifest)
}

/// A name derived from the installer's own file stem, lowercased, for when
/// `--name` is not given: `Setup.exe` -> `setup`, `RootsMagic12Setup.exe`
/// -> `rootsmagic12setup`.
fn default_app_name(installer: &std::path::Path) -> Option<String> {
    installer
        .file_stem()
        .map(|stem| stem.to_string_lossy().to_ascii_lowercase())
}

fn usage() -> i32 {
    eprintln!(
        "usage: tequila install <Setup.exe> [--name NAME] [--display headless|linux] [--timeout-ms MILLISECONDS]"
    );
    EXIT_USAGE
}

/// Expands `--app NAME` (if present, at most once) into `--drive
/// C=<apps_root>/NAME/drive_c`, so `tequila run --app NAME <path>` is a
/// shorthand for mapping C: to that application's directory. Does not
/// touch `run.rs`'s own argument parsing at all: this rewrites the raw
/// argument list before it ever reaches `run::run`, the same way a shell
/// alias would.
pub(crate) fn expand_app_flag(args: &[String]) -> Result<Vec<String>, String> {
    let mut out = Vec::with_capacity(args.len());
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == "--app" {
            let name = iter.next().ok_or("--app needs a value")?;
            let drive_c = apps_root().join(name).join("drive_c");
            out.push("--drive".to_string());
            out.push(format!("C={}", drive_c.display()));
        } else {
            out.push(arg.clone());
        }
    }
    Ok(out)
}

/// `tequila install <Setup.exe> [--name NAME] [--display headless|linux]
/// [--timeout-ms MILLISECONDS]`: creates a fresh, Tequila-owned application
/// directory under `apps_root()` and runs the installer inside it, so its
/// files land in a durable, named location `tequila run --app NAME
/// <relative .exe path>` can reuse afterward without typing out `--drive`.
pub fn run(args: &[String]) -> i32 {
    let mut installer_path: Option<&str> = None;
    let mut name: Option<&str> = None;
    let mut display = "linux";
    let mut timeout_ms: Option<&str> = None;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--name" => {
                name = match iter.next() {
                    Some(value) => Some(value.as_str()),
                    None => {
                        eprintln!("tequila: --name needs a value");
                        return usage();
                    }
                }
            }
            "--display" => {
                display = match iter.next() {
                    Some(value) => value.as_str(),
                    None => {
                        eprintln!("tequila: --display needs a value");
                        return usage();
                    }
                }
            }
            "--timeout-ms" => {
                timeout_ms = match iter.next() {
                    Some(value) => Some(value.as_str()),
                    None => {
                        eprintln!("tequila: --timeout-ms needs a value");
                        return usage();
                    }
                }
            }
            other if installer_path.is_none() && !other.starts_with("--") => {
                installer_path = Some(other);
            }
            other => {
                eprintln!("tequila: unrecognized argument '{other}'");
                return usage();
            }
        }
    }
    let Some(installer_path) = installer_path else {
        return usage();
    };
    let installer = PathBuf::from(installer_path);
    if !installer.is_file() {
        eprintln!("tequila: cannot read '{installer_path}'");
        return EXIT_NOT_FOUND;
    }
    let Some(installer) = std::fs::canonicalize(&installer).ok() else {
        eprintln!("tequila: cannot resolve '{installer_path}'");
        return EXIT_NOT_FOUND;
    };
    let name = match name {
        Some(name) => name.to_string(),
        None => match default_app_name(&installer) {
            Some(name) if !name.is_empty() => name,
            _ => {
                eprintln!("tequila: cannot derive an application name from '{installer_path}'; pass --name");
                return EXIT_USAGE;
            }
        },
    };

    let app_dir = apps_root().join(&name);
    let drive_c = app_dir.join("drive_c");
    if let Err(e) = create_drive_c_skeleton(&drive_c) {
        eprintln!("tequila: cannot create application directory '{}': {e}", app_dir.display());
        return EXIT_NOT_FOUND;
    }
    if let Err(e) = write_manifest(&app_dir, &name, &installer) {
        eprintln!("tequila: cannot write manifest in '{}': {e}", app_dir.display());
        return EXIT_NOT_FOUND;
    }

    eprintln!(
        "tequila: installing '{}' as application '{name}' in {}",
        installer.display(),
        app_dir.display()
    );

    let drive_spec = format!("C={}", drive_c.display());
    let mut run_args: Vec<String> = vec!["--drive".into(), drive_spec, "--display".into(), display.into()];
    if let Some(timeout_ms) = timeout_ms {
        run_args.push("--timeout-ms".into());
        run_args.push(timeout_ms.into());
    }
    run_args.push(installer.to_string_lossy().into_owned());

    let code = super::run::run(&run_args);
    if code == 0 {
        eprintln!(
            "tequila: installed. Launch with: tequila run --app {name} <relative .exe path under C:\\>"
        );
    }
    code
}
