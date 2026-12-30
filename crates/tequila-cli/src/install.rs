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

use std::path::{Path, PathBuf};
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
/// today and this doesn't need one yet. `source_key` is `installer` or
/// `adopted-from`, matching how the application's files got there.
fn write_manifest(
    app_dir: &Path,
    name: &str,
    source_key: &str,
    source: &Path,
) -> std::io::Result<()> {
    let created = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let manifest = format!(
        "name={name}\n{source_key}={}\ncreated={created}\n",
        source.display()
    );
    std::fs::write(app_dir.join("tequila-app.manifest"), manifest)
}

/// A name derived from a path's own file stem, lowercased, for when
/// `--name` is not given: `Setup.exe` -> `setup`, `RootsMagic 12` (a
/// directory, for `--adopt`) -> `rootsmagic 12`.
fn default_app_name(path: &Path) -> Option<String> {
    path.file_stem()
        .map(|stem| stem.to_string_lossy().to_ascii_lowercase())
}

/// Copies `src`'s whole tree into `dst`, which must not already exist.
/// Symlinks are skipped (reported, not followed or recreated): an adopted
/// application's own files are always regular files or directories in
/// every case seen so far, and silently dereferencing a link (which
/// could point outside `src`, e.g. a Wine prefix's `Documents` link) is
/// worse than leaving a clear gap.
fn copy_dir_recursive(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if file_type.is_dir() {
            copy_dir_recursive(&from, &to)?;
        } else if file_type.is_file() {
            std::fs::copy(&from, &to)?;
        } else {
            eprintln!("tequila: skipping non-regular entry '{}'", from.display());
        }
    }
    Ok(())
}

fn usage() -> i32 {
    eprintln!(
        "usage: tequila install <Setup.exe> [--name NAME] [--display headless|linux] [--timeout-ms MILLISECONDS]"
    );
    eprintln!(
        "       tequila install --adopt <existing-app-dir> [--name NAME] [--dest \"Program Files\\\\App Name\"]"
    );
    EXIT_USAGE
}

/// A relative Windows-style path (backslashes allowed) is safe to join
/// under a fresh `drive_c`: not absolute, and no `..` component escaping
/// it. `--dest` is the one place in `install` that takes a path from the
/// user to join rather than just read, so it's the one place this needs
/// checking.
fn safe_relative_dest(dest_rel: &str) -> Option<PathBuf> {
    let normalized = dest_rel.replace('\\', "/");
    let path = Path::new(&normalized);
    if path.is_absolute()
        || path
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return None;
    }
    Some(path.to_path_buf())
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
/// [--timeout-ms MILLISECONDS]`, or `tequila install --adopt
/// <existing-app-dir> [--name NAME] [--dest "Program Files\App Name"]`:
/// either runs an installer, or copies an already-installed application's
/// files, into a fresh, Tequila-owned application directory under
/// `apps_root()`, so they land in a durable, named location `tequila run
/// --app NAME <relative .exe path>` can reuse afterward without typing out
/// `--drive`.
///
/// `--adopt` exists because a real installer is often a 32-bit (`PE32`)
/// stub even for an otherwise 64-bit-compatible application — Tequila is
/// 64-bit-only, so it can't run that stub at all (see `next_step.md`'s
/// account of trying this against the real RootsMagic 12 installer). For
/// an application already installed some other way (by hand, by a real
/// Windows install, or by Wine), `--adopt` brings its files under
/// Tequila's own management without needing to run its installer again.
pub fn run(args: &[String]) -> i32 {
    let mut installer_path: Option<&str> = None;
    let mut adopt_dir: Option<&str> = None;
    let mut dest: Option<&str> = None;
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
            "--adopt" => {
                adopt_dir = match iter.next() {
                    Some(value) => Some(value.as_str()),
                    None => {
                        eprintln!("tequila: --adopt needs a directory");
                        return usage();
                    }
                }
            }
            "--dest" => {
                dest = match iter.next() {
                    Some(value) => Some(value.as_str()),
                    None => {
                        eprintln!("tequila: --dest needs a value");
                        return usage();
                    }
                }
            }
            other if installer_path.is_none() && adopt_dir.is_none() && !other.starts_with("--") => {
                installer_path = Some(other);
            }
            other => {
                eprintln!("tequila: unrecognized argument '{other}'");
                return usage();
            }
        }
    }

    match (installer_path, adopt_dir) {
        (Some(_), Some(_)) => {
            eprintln!("tequila: pass either an installer or --adopt, not both");
            usage()
        }
        (None, None) => usage(),
        (Some(installer_path), None) => run_installer(installer_path, name, display, timeout_ms),
        (None, Some(adopt_path)) => run_adopt(adopt_path, name, dest),
    }
}

fn run_installer(
    installer_path: &str,
    name: Option<&str>,
    display: &str,
    timeout_ms: Option<&str>,
) -> i32 {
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
    if let Err(e) = write_manifest(&app_dir, &name, "installer", &installer) {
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

fn run_adopt(adopt_path: &str, name: Option<&str>, dest: Option<&str>) -> i32 {
    let source = PathBuf::from(adopt_path);
    if !source.is_dir() {
        eprintln!("tequila: --adopt needs an existing directory: '{adopt_path}'");
        return EXIT_NOT_FOUND;
    }
    let Some(source) = std::fs::canonicalize(&source).ok() else {
        eprintln!("tequila: cannot resolve '{adopt_path}'");
        return EXIT_NOT_FOUND;
    };
    let name = match name {
        Some(name) => name.to_string(),
        None => match default_app_name(&source) {
            Some(name) if !name.is_empty() => name,
            _ => {
                eprintln!("tequila: cannot derive an application name from '{adopt_path}'; pass --name");
                return EXIT_USAGE;
            }
        },
    };

    let dest_rel = match dest {
        Some(dest) => match safe_relative_dest(dest) {
            Some(path) => path,
            None => {
                eprintln!("tequila: --dest must be a relative path under C:\\, without '..'");
                return EXIT_USAGE;
            }
        },
        None => {
            let source_basename = source
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| name.clone());
            Path::new("Program Files").join(source_basename)
        }
    };

    let app_dir = apps_root().join(&name);
    let drive_c = app_dir.join("drive_c");
    if let Err(e) = create_drive_c_skeleton(&drive_c) {
        eprintln!("tequila: cannot create application directory '{}': {e}", app_dir.display());
        return EXIT_NOT_FOUND;
    }

    let dest_path = drive_c.join(&dest_rel);
    if dest_path.exists() {
        eprintln!(
            "tequila: '{}' already exists; refusing to overwrite",
            dest_path.display()
        );
        return EXIT_USAGE;
    }

    eprintln!(
        "tequila: adopting '{}' as application '{name}', copying into {}",
        source.display(),
        dest_path.display()
    );
    if let Err(e) = copy_dir_recursive(&source, &dest_path) {
        eprintln!(
            "tequila: cannot copy '{}' into '{}': {e}",
            source.display(),
            dest_path.display()
        );
        return EXIT_NOT_FOUND;
    }
    if let Err(e) = write_manifest(&app_dir, &name, "adopted-from", &source) {
        eprintln!("tequila: cannot write manifest in '{}': {e}", app_dir.display());
        return EXIT_NOT_FOUND;
    }

    eprintln!(
        "tequila: adopted. Launch with: tequila run --app {name} \"{}\"",
        dest_path.display()
    );
    0
}
