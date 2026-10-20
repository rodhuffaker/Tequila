use std::path::{Path, PathBuf};

use std::sync::Arc;
use tequila_fs::Namespace;
use tequila_host_linux::LinuxHost;
use tequila_loader::map_image;
use tequila_observe::FlightRecorder;

use tequila_display_linux::LinuxDisplay;
use tequila_host::DisplayHost;
use tequila_runtime::{builtin_registry_with_options, run_image, DirectoryModules, ProcessOptions};

/// The command could not be started, as opposed to the guest running and
/// exiting non-zero. Follows the shell convention.
const EXIT_NOT_FOUND: i32 = 127;
const EXIT_CANNOT_EXECUTE: i32 = 126;
const EXIT_USAGE: i32 = 2;

struct Options<'a> {
    trace: bool,
    trace_file: Option<&'a str>,
    /// Optional diagnostic deadline. Timeout snapshots the recorder when
    /// tracing, then terminates the host process with exit code 124.
    timeout_ms: Option<u64>,
    path: &'a str,
    drives: Vec<(char, &'a str)>,
    /// `--display headless|linux`: where windows are shown. Headless (the
    /// default) needs no desktop and shows nothing; `linux` opens real
    /// windows on the session's X11 or Wayland display.
    display: &'a str,
    /// `--env NAME=VALUE`: the guest's starting environment variables. Not
    /// a default: with none given, the guest's environment is empty, as a
    /// fresh registry's is (see `builtin_registry_with_environment`).
    env: Vec<(&'a str, &'a str)>,
    /// Everything after a literal `--`: the guest's own arguments, passed
    /// through untouched. `tequila`'s own flags must come before the path;
    /// nothing after `--` is looked at.
    guest_args: Vec<&'a str>,
}

/// `--drive C=/some/dir`: which host directory a drive letter is.
fn parse_drive(spec: &str) -> Option<(char, &str)> {
    let (letter, dir) = spec.split_once('=')?;
    let mut chars = letter.chars();
    let (l, rest) = (chars.next()?, chars.next());
    (rest.is_none() && l.is_ascii_alphabetic() && !dir.is_empty()).then_some((l, dir))
}

/// `--env NAME=VALUE`: `NAME` non-empty, no `=` inside it (`VALUE` may
/// contain one).
fn parse_env(spec: &str) -> Option<(&str, &str)> {
    let (name, value) = spec.split_once('=')?;
    (!name.is_empty()).then_some((name, value))
}

fn parse_args(args: &[String]) -> Result<Options<'_>, String> {
    let mut trace = false;
    let mut trace_file = None;
    let mut timeout_ms = None;
    let mut path = None;
    let mut drives = Vec::new();
    let mut env = Vec::new();
    let mut display = "headless";
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--trace" => trace = true,
            "--trace-file" => {
                trace_file = Some(iter.next().ok_or("--trace-file needs a path")?.as_str());
            }
            "--timeout-ms" => {
                let value = iter.next().ok_or("--timeout-ms needs a positive integer")?;
                timeout_ms = Some(
                    value
                        .parse::<u64>()
                        .ok()
                        .filter(|ms| *ms > 0)
                        .ok_or("--timeout-ms needs a positive integer")?,
                );
            }
            "--drive" => {
                let spec = iter
                    .next()
                    .ok_or("--drive needs a value like C=/some/dir")?;
                drives.push(
                    parse_drive(spec).ok_or_else(|| {
                        format!("bad --drive '{spec}': expected LETTER=DIRECTORY")
                    })?,
                );
            }
            "--display" => {
                display = match iter.next().map(String::as_str) {
                    Some(d @ ("headless" | "linux")) => d,
                    Some(other) => {
                        return Err(format!(
                            "bad --display '{other}': expected headless or linux"
                        ))
                    }
                    None => return Err("--display needs headless or linux".into()),
                };
            }
            "--env" => {
                let spec = iter.next().ok_or("--env needs a value like NAME=VALUE")?;
                env.push(
                    parse_env(spec)
                        .ok_or_else(|| format!("bad --env '{spec}': expected NAME=VALUE"))?,
                );
            }
            "--" if path.is_some() => {
                return Ok(Options {
                    trace,
                    trace_file,
                    timeout_ms,
                    path: path.expect("checked above"),
                    drives,
                    display,
                    env,
                    guest_args: iter.map(String::as_str).collect(),
                });
            }
            other if path.is_none() && !other.starts_with("--") => path = Some(other),
            other => return Err(format!("unexpected argument '{other}'")),
        }
    }
    Ok(Options {
        trace,
        trace_file,
        timeout_ms,
        path: path.ok_or("no executable given")?,
        drives,
        display,
        env,
        guest_args: Vec::new(),
    })
}

/// The text `GetCommandLineA`/`W` hand back: the image name as it was
/// invoked, then each argument, quoted enough to survive a round trip
/// through a whitespace-and-quotes splitter (a word containing either is
/// wrapped in quotes, with any quote inside it backslash-escaped). Real
/// `CreateProcess` commits to no quoting convention at all: the command
/// line is whatever the caller wrote, and a full re-implementation of the
/// documented `CommandLineToArgvW` backslash rules is not attempted here
/// (see docs/BEHAVIOR_LEDGER.md).
fn build_command_line(path: &str, guest_args: &[&str]) -> String {
    let mut line = quote_arg(path);
    for arg in guest_args {
        line.push(' ');
        line.push_str(&quote_arg(arg));
    }
    line
}

/// Reverse the configured drive mappings for the image's canonical host
/// path. Prefer the deepest root, then the first drive letter. This is a
/// CLI policy: command-line text remains exactly as supplied by the user.
fn image_path_in_namespace(path: &Path, namespace: &Namespace) -> Option<String> {
    let image = path.canonicalize().ok()?;
    let mut best: Option<(usize, String)> = None;
    for (drive, root) in namespace.drives() {
        let Ok(root) = root.canonicalize() else {
            continue;
        };
        if !root.is_dir() {
            continue;
        }
        let Ok(relative) = image.strip_prefix(&root) else {
            continue;
        };
        let Some(components) = relative
            .iter()
            .map(|p| p.to_str().map(str::to_owned))
            .collect::<Option<Vec<_>>>()
        else {
            continue;
        };
        let candidate = tequila_fs::AbsPath {
            drive,
            components,
            trailing_separator: false,
            extended: false,
        };
        let text = candidate.to_windows();
        // Linux allows names which ordinary Windows paths cannot express.
        // Never publish a path that normalizes to another file or device.
        if tequila_fs::parse(&text, &tequila_fs::WinCwd::root(drive))
            != Ok(tequila_fs::Parsed::Path(candidate))
        {
            continue;
        }
        let depth = root.components().count();
        if best
            .as_ref()
            .is_none_or(|(old_depth, _)| depth > *old_depth)
        {
            best = Some((depth, text));
        }
    }
    best.map(|(_, text)| text)
}

fn quote_arg(arg: &str) -> String {
    if !arg.is_empty() && arg.chars().all(|c| c != ' ' && c != '\t' && c != '"') {
        return arg.to_string();
    }
    let mut quoted = String::from("\"");
    for c in arg.chars() {
        if c == '"' {
            quoted.push('\\');
        }
        quoted.push(c);
    }
    quoted.push('"');
    quoted
}

/// When the executable is installed inside a Wine prefix, map C: to the
/// prefix's drive_c so its ProgramData and user profile stay visible. For
/// standalone executables, keep the usual executable-directory mapping.
fn default_c_drive(path: &Path, executable_dir: &Path) -> PathBuf {
    path.ancestors()
        .find(|ancestor| {
            ancestor
                .file_name()
                .is_some_and(|name| name.to_string_lossy().eq_ignore_ascii_case("drive_c"))
        })
        .map(Path::to_path_buf)
        .unwrap_or_else(|| executable_dir.to_path_buf())
}

/// Wine's standard per-user Documents link commonly points outside `drive_c`
/// (usually to the host Documents directory). Expose that exact C: subtree as
/// an alias so apps can use their existing Windows paths without mapping a
/// second drive. Other links remain subject to the namespace boundary.
fn map_wine_documents(namespace: &mut Namespace, drive_c: &Path) {
    let Ok(users) = std::fs::read_dir(drive_c.join("users")) else {
        return;
    };
    for user in users.flatten() {
        let user_path = user.path();
        let documents = user_path.join("Documents");
        if !std::fs::symlink_metadata(&documents)
            .is_ok_and(|metadata| metadata.file_type().is_symlink())
        {
            continue;
        }
        let Ok(target) = std::fs::canonicalize(&documents) else {
            continue;
        };
        if !target.is_dir() {
            continue;
        }
        let Some(username) = user_path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        namespace.map_path_alias(format!(r"C:\users\{username}\Documents"), target);
    }
}

/// Runs `tequila run [--trace] [--timeout-ms MILLISECONDS] [--drive X=DIR]... [--env NAME=VALUE]...
/// [--display headless|linux]
/// <path> [-- args...]`: maps the PE32+ executable and the application DLLs
/// beside it, runs it, and exits with the process's exit code (Linux keeps
/// only the low 8 bits of an exit status).
///
/// `--drive` says which host directory a drive letter is; only mapped
/// drives exist. With none given, `C:` is the executable's own directory,
/// as an installed application would see it. `--env` sets a starting
/// environment variable; with none given, the guest's environment is
/// empty, not a default inherited from anywhere. With `--trace` the flight
/// recorder is written to stderr as newline-delimited JSON afterwards.
/// `--trace-file` writes every event as newline-delimited JSON to the named
/// file as it is recorded, without losing events to ring eviction.
/// Anything after a literal `--` is the guest's own command-line
/// arguments: `GetCommandLineA`/`W` return `path` followed by them, quoted
/// (see [`build_command_line`]). Exits the process itself with the guest's
/// exit code, or a code of its own when the guest could not be run.
pub fn run(args: &[String]) -> i32 {
    let options = match parse_args(args) {
        Ok(o) => o,
        Err(message) => {
            eprintln!("tequila: {message}");
            return usage();
        }
    };
    let path = options.path;

    let data = match std::fs::read(path) {
        Ok(data) => data,
        Err(e) => {
            eprintln!("tequila: cannot read '{path}': {e}");
            return EXIT_NOT_FOUND;
        }
    };

    // Application DLLs, and the default C:, are found next to the
    // executable.
    let dir = Path::new(path)
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut namespace = Namespace::new();
    namespace.map_drive('C', default_c_drive(Path::new(path), dir));
    for (letter, host_dir) in &options.drives {
        namespace.map_drive(*letter, host_dir);
    }
    if let Some(drive_c) = namespace.drive_root('C').map(Path::to_path_buf) {
        if drive_c
            .file_name()
            .is_some_and(|name| name.to_string_lossy().eq_ignore_ascii_case("drive_c"))
        {
            map_wine_documents(&mut namespace, &drive_c);
        }
    }

    let display: Option<Arc<dyn DisplayHost>> = match options.display {
        "linux" => match LinuxDisplay::new() {
            Ok(d) => Some(Arc::new(d)),
            Err(e) => {
                eprintln!("tequila: cannot open the display: {e}");
                return EXIT_CANNOT_EXECUTE;
            }
        },
        _ => None, // a fresh headless display
    };
    let host = LinuxHost::new().with_file_dialogs(options.display == "linux");
    let recorder = if let Some(trace_path) = options.trace_file {
        let file = match std::fs::File::create(trace_path) {
            Ok(file) => file,
            Err(error) => {
                eprintln!("tequila: cannot create trace file '{trace_path}': {error}");
                return EXIT_CANNOT_EXECUTE;
            }
        };
        FlightRecorder::with_trace_file(32_768, file)
    } else {
        FlightRecorder::new(32_768)
    };
    let command_line = build_command_line(path, &options.guest_args);
    let image_path = image_path_in_namespace(Path::new(path), &namespace).unwrap_or_default();
    let mut provider = DirectoryModules::new(dir);
    if let Some((parent, _)) = image_path.rsplit_once('\\') {
        provider = provider.with_guest_directory(parent.to_string());
    }
    let provider = Arc::new(provider);
    let environment = options
        .env
        .iter()
        .map(|(n, v)| (n.to_string(), v.to_string()))
        .collect();
    execute(
        path,
        &data,
        &host,
        provider.as_ref(),
        ProcessOptions {
            namespace,
            command_line,
            image_path,
            environment,
            display,
            // The same directory `run_image` itself asks for the main
            // image's own application DLLs, so a `LoadLibrary` of one
            // nothing imports finds it too.
            provider: Some(provider.clone()),
        },
        &recorder,
        options.trace,
        options.timeout_ms,
    )
}

/// Runs the executable and ends the host process with its exit code.
///
/// It exits from inside, while the mapped image is still alive, without
/// running destructors: a guest thread that could not be stopped may still
/// be executing in the images and stacks those destructors would unmap, and
/// the operating system reclaims everything anyway.
fn execute(
    path: &str,
    data: &[u8],
    host: &LinuxHost,
    modules: &DirectoryModules,
    process: ProcessOptions,
    recorder: &FlightRecorder,
    trace: bool,
    timeout_ms: Option<u64>,
) -> ! {
    // A host watchdog can stop even a guest spinning without imported calls.
    // End the entire host process: never unmap memory beneath executing guest code.
    if let Some(ms) = timeout_ms {
        let recorder = recorder.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(ms));
            eprintln!("tequila: execution timed out after {ms} ms");
            if let Err(e) = recorder.flush_trace_file() {
                eprintln!("tequila: cannot flush trace file: {e}");
            }
            if trace {
                if let Err(e) = recorder.freeze_to_writer(&mut std::io::stderr().lock()) {
                    eprintln!("tequila: cannot write trace: {e}");
                }
            }
            std::process::exit(124);
        });
    }

    let finish = |code: i32| -> ! {
        if let Err(e) = recorder.flush_trace_file() {
            eprintln!("tequila: cannot flush trace file: {e}");
        }
        if trace {
            if let Err(e) = recorder.freeze_to_writer(&mut std::io::stderr().lock()) {
                eprintln!("tequila: cannot write trace: {e}");
            }
        }
        std::process::exit(code)
    };

    let image = match map_image(data, host, Some(recorder)) {
        Ok(image) => image,
        Err(e) => {
            eprintln!("tequila: '{path}' failed to map: {e}");
            finish(EXIT_CANNOT_EXECUTE)
        }
    };
    // An image runs until it calls an import Tequila does not implement.
    let registry = builtin_registry_with_options(host, process);
    match run_image(&image, host, modules, &registry, Some(recorder)) {
        Ok(outcome) => finish((outcome.exit_code & 0xff) as i32),
        Err(e) => {
            eprintln!("tequila: cannot run '{path}': {e}");
            finish(EXIT_CANNOT_EXECUTE)
        }
    }
}

fn usage() -> i32 {
    eprintln!(
        "usage: tequila run [--trace] [--trace-file PATH] [--timeout-ms MILLISECONDS] [--drive LETTER=DIR]... [--env NAME=VALUE]... [--display headless|linux] <file.exe> [-- args...]"
    );
    EXIT_USAGE
}
