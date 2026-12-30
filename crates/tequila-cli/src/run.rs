use std::io::Write;
use std::path::{Path, PathBuf};

use std::sync::Arc;
use tequila_fs::Namespace;
use tequila_host_linux::LinuxHost;
use tequila_loader::{map_image, MappedImage};
use tequila_observe::FlightRecorder;

use tequila_display_headless::HeadlessDisplay;
use tequila_display_linux::LinuxDisplay;
use tequila_host::{DisplayHost, HostMemory, Protection};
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
    cwd: Option<&'a str>,
    /// `--display headless|linux`: where windows are shown. Headless (the
    /// default) needs no desktop and shows nothing; `linux` opens real
    /// windows on the session's X11 or Wayland display.
    display: &'a str,
    /// `--env NAME=VALUE`: the guest's starting environment variables. Not
    /// a default: with none given, the guest's environment is empty, as a
    /// fresh registry's is (see `builtin_registry_with_environment`).
    env: Vec<(&'a str, &'a str)>,
    /// `--dump-frame DIR`: on exit (timeout or guest exit), write every
    /// live headless surface's last presented frame to `DIR` as a PPM
    /// named by its surface id. Headless-only diagnostic; the point is
    /// confirming a window actually rendered visible content rather than
    /// a blank surface, without needing a desktop.
    dump_frame: Option<&'a str>,
    /// `--click X,Y[,N]` and `--click-surface ID,X,Y[,N]` (repeatable,
    /// headless only): injects N left clicks (default 1) at that point on
    /// the focused surface or the explicitly named surface, respectively.
    /// A double-click can open dialogs like Edit Person. Clicks are spaced
    /// 3 seconds apart, starting 3 seconds after startup.
    /// A coarse way to
    /// script past a screen with nothing to wait on besides a fixed delay;
    /// `tests.rs`'s headless probes wait on a window title appearing
    /// instead, when the guest gives one to wait on.
    clicks: Vec<Click>,
    /// Everything after a literal `--`: the guest's own arguments, passed
    /// through untouched. `tequila`'s own flags must come before the path;
    /// nothing after `--` is looked at.
    guest_args: Vec<&'a str>,
}

#[derive(Clone, Copy)]
struct Click {
    surface: Option<u64>,
    x: i32,
    y: i32,
    count: u32,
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
    let mut cwd = None;
    let mut env = Vec::new();
    let mut display = "headless";
    let mut dump_frame = None;
    let mut clicks = Vec::new();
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
            "--cwd" => {
                cwd = Some(iter.next().ok_or("--cwd needs a host directory")?.as_str());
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
            "--dump-frame" => {
                dump_frame = Some(
                    iter.next()
                        .ok_or("--dump-frame needs a directory")?
                        .as_str(),
                );
            }
            "--click" | "--click-surface" => {
                let option = arg.as_str();
                let spec = iter.next().ok_or_else(|| {
                    if option == "--click-surface" {
                        "--click-surface needs a value like ID,X,Y".to_owned()
                    } else {
                        "--click needs a value like X,Y".to_owned()
                    }
                })?;
                let mut parts = spec.split(',');
                let surface = if option == "--click-surface" {
                    Some(
                        parts
                            .next()
                            .and_then(|v| v.trim().parse::<u64>().ok())
                            .ok_or("bad --click-surface: expected ID,X,Y[,N]")?,
                    )
                } else {
                    None
                };
                let x = parts
                    .next()
                    .and_then(|v| v.trim().parse::<i32>().ok())
                    .ok_or("bad click coordinates: expected X,Y[,N]")?;
                let y = parts
                    .next()
                    .and_then(|v| v.trim().parse::<i32>().ok())
                    .ok_or("bad click coordinates: expected X,Y[,N]")?;
                // Optional third field: number of clicks (2 = double-click).
                let count = parts
                    .next()
                    .and_then(|v| v.trim().parse::<u32>().ok())
                    .unwrap_or(1)
                    .max(1);
                if parts.next().is_some() {
                    return Err("bad click: expected X,Y[,N] or ID,X,Y[,N]".into());
                }
                clicks.push(Click {
                    surface,
                    x,
                    y,
                    count,
                });
            }
            "--" if path.is_some() => {
                if dump_frame.is_some() && display == "linux" {
                    return Err("--dump-frame needs --display headless (the default)".into());
                }
                if !clicks.is_empty() && display == "linux" {
                    return Err("--click and --click-surface need --display headless".into());
                }
                return Ok(Options {
                    trace,
                    trace_file,
                    timeout_ms,
                    path: path.expect("checked above"),
                    drives,
                    cwd,
                    display,
                    env,
                    dump_frame,
                    clicks,
                    guest_args: iter.map(String::as_str).collect(),
                });
            }
            other if path.is_none() && !other.starts_with("--") => path = Some(other),
            other => return Err(format!("unexpected argument '{other}'")),
        }
    }
    if dump_frame.is_some() && display == "linux" {
        return Err("--dump-frame needs --display headless (the default)".into());
    }
    Ok(Options {
        trace,
        trace_file,
        timeout_ms,
        path: path.ok_or("no executable given")?,
        drives,
        cwd,
        display,
        env,
        dump_frame,
        clicks,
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
/// [--display headless|linux] [--dump-frame DIR]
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
/// `--dump-frame DIR` (headless display only) writes every live surface's
/// last presented frame to `DIR` as a PPM on exit, so a headless run can be
/// checked visually without a desktop.
/// `--click X,Y` or `--click-surface ID,X,Y` (repeatable, headless only)
/// scripts past screens with no title or other state to wait on: each one
/// injects a left click at that point on the focused or named surface,
/// respectively, 3 seconds after the previous click or startup.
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
    if options.drives.is_empty() {
        namespace.map_drive('C', default_c_drive(Path::new(path), dir));
    }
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

    let current_directory = if let Some(host_dir) = options.cwd {
        let host_path = match Path::new(host_dir).canonicalize() {
            Ok(path) if path.is_dir() => path,
            _ => {
                eprintln!("tequila: --cwd is not an existing directory: '{host_dir}'");
                return EXIT_USAGE;
            }
        };
        let Some(windows_path) = namespace.windows_path(&host_path) else {
            eprintln!("tequila: --cwd is outside the mapped filesystem: '{host_dir}'");
            return EXIT_USAGE;
        };
        let drive = windows_path.chars().next().unwrap_or('C');
        match tequila_fs::parse(&windows_path, &tequila_fs::WinCwd::root(drive)) {
            Ok(tequila_fs::Parsed::Path(path)) => Some(tequila_fs::WinCwd {
                drive: path.drive,
                dir: path.components,
            }),
            _ => {
                eprintln!("tequila: invalid --cwd: '{host_dir}'");
                return EXIT_USAGE;
            }
        }
    } else {
        None
    };

    // Built explicitly (rather than left to the registry's own default)
    // only when `--dump-frame` or `--click` needs a handle to read surfaces
    // back from, or inject into, after/during the run.
    let headless: Option<Arc<HeadlessDisplay>> = ((options.dump_frame.is_some()
        || !options.clicks.is_empty())
        && options.display != "linux")
        .then(|| Arc::new(HeadlessDisplay::new()));
    if !options.clicks.is_empty() {
        let headless = headless.clone().expect("built above when clicks is set");
        let clicks = options.clicks.clone();
        std::thread::spawn(move || {
            use tequila_host::DisplayEvent;
            for click in clicks {
                std::thread::sleep(std::time::Duration::from_secs(3));
                // RootsMagic can spend several seconds initializing its
                // graphics and font services before it creates a surface.
                // Retry rather than dropping the scripted click at the
                // original three-second mark.
                let mut surface_id = None;
                for _ in 0..60 {
                    let surfaces = headless.surfaces().into_iter().filter(|(id, surface)| {
                        surface.visible && click.surface.is_none_or(|wanted| id.0 == wanted)
                    });
                    surface_id = if click.surface.is_some() {
                        surfaces.map(|(id, _)| id).next()
                    } else {
                        surfaces
                            .max_by_key(|(_, surface)| {
                                (
                                    surface.focused,
                                    u64::from(surface.width) * u64::from(surface.height),
                                )
                            })
                            .map(|(id, _)| id)
                    };
                    if surface_id.is_some() {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(500));
                }
                let Some(id) = surface_id else {
                    eprintln!("tequila: --click found no surface");
                    return;
                };
                headless.inject(
                    id,
                    DisplayEvent::PointerMoved {
                        x: click.x,
                        y: click.y,
                    },
                );
                // `count` presses in quick succession: 2 = a double-click,
                // which RootsMagic needs to open Edit Person from a list/grid.
                for i in 0..click.count {
                    if i > 0 {
                        std::thread::sleep(std::time::Duration::from_millis(60));
                    }
                    headless.inject(
                        id,
                        DisplayEvent::PointerButton {
                            button: tequila_host::PointerButton::Left,
                            pressed: true,
                        },
                    );
                    headless.inject(
                        id,
                        DisplayEvent::PointerButton {
                            button: tequila_host::PointerButton::Left,
                            pressed: false,
                        },
                    );
                }
                eprintln!(
                    "tequila: --click{} injected at ({}, {}) x{}",
                    click
                        .surface
                        .map(|id| format!("-surface {id}"))
                        .unwrap_or_default(),
                    click.x,
                    click.y,
                    click.count
                );
            }
        });
    }
    let display: Option<Arc<dyn DisplayHost>> = match options.display {
        "linux" => match LinuxDisplay::new() {
            Ok(d) => Some(Arc::new(d)),
            Err(e) => {
                eprintln!("tequila: cannot open the display: {e}");
                return EXIT_CANNOT_EXECUTE;
            }
        },
        _ => headless.clone().map(|h| h as Arc<dyn DisplayHost>), // a fresh headless display
    };
    let host = LinuxHost::new().with_file_dialogs(options.display == "linux");
    // Recording every imported API call is useful when debugging, but it
    // allocates and formats a JSON event per call. Keep normal application
    // runs off that hot path unless the user explicitly asks for a trace.
    let recorder: Option<FlightRecorder> = if let Some(trace_path) = options.trace_file {
        let file = match std::fs::File::create(trace_path) {
            Ok(file) => file,
            Err(error) => {
                eprintln!("tequila: cannot create trace file '{trace_path}': {error}");
                return EXIT_CANNOT_EXECUTE;
            }
        };
        Some(FlightRecorder::with_trace_file(32_768, file))
    } else if options.trace {
        Some(FlightRecorder::new(32_768))
    } else {
        None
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
            current_directory,
            command_line,
            image_path,
            environment,
            display,
            // The same directory `run_image` itself asks for the main
            // image's own application DLLs, so a `LoadLibrary` of one
            // nothing imports finds it too.
            provider: Some(provider.clone()),
        },
        recorder.as_ref(),
        options.trace,
        options.timeout_ms,
        options
            .dump_frame
            .map(|dir| (headless.expect("built above"), dir.to_string())),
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
    recorder: Option<&FlightRecorder>,
    trace: bool,
    timeout_ms: Option<u64>,
    dump_frame: Option<(Arc<HeadlessDisplay>, String)>,
) -> ! {
    // A host watchdog can stop even a guest spinning without imported calls.
    // End the entire host process: never unmap memory beneath executing guest code.
    if let Some(ms) = timeout_ms {
        let recorder = recorder.cloned();
        let dump_frame = dump_frame.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(ms));
            eprintln!("tequila: execution timed out after {ms} ms");
            if let Some(recorder) = &recorder {
                if let Err(e) = recorder.flush_trace_file() {
                    eprintln!("tequila: cannot flush trace file: {e}");
                }
            }
            if trace {
                if let Some(recorder) = &recorder {
                    if let Err(e) = recorder.freeze_to_writer(&mut std::io::stderr().lock()) {
                        eprintln!("tequila: cannot write trace: {e}");
                    }
                }
            }
            if let Some((headless, dir)) = &dump_frame {
                dump_frames(headless, dir);
            }
            std::process::exit(124);
        });
    }

    let finish = |code: i32| -> ! {
        if let Some(recorder) = recorder {
            if let Err(e) = recorder.flush_trace_file() {
                eprintln!("tequila: cannot flush trace file: {e}");
            }
        }
        if trace {
            if let Some(recorder) = recorder {
                if let Err(e) = recorder.freeze_to_writer(&mut std::io::stderr().lock()) {
                    eprintln!("tequila: cannot write trace: {e}");
                }
            }
        }
        if let Some((headless, dir)) = &dump_frame {
            dump_frames(headless, dir);
        }
        std::process::exit(code)
    };

    let mut image = match map_image(data, host, recorder) {
        Ok(image) => image,
        Err(e) => {
            eprintln!("tequila: '{path}' failed to map: {e}");
            finish(EXIT_CANNOT_EXECUTE)
        }
    };
    if rootsmagic_12_path(path) && patch_rootsmagic_null_border(&mut image, host) {
        eprintln!("tequila: applied RootsMagic 12 null-border compatibility guard");
    }
    // An image runs until it calls an import Tequila does not implement.
    let registry = builtin_registry_with_options(host, process);
    match run_image(&image, host, modules, &registry, recorder) {
        Ok(outcome) => finish((outcome.exit_code & 0xff) as i32),
        Err(e) => {
            eprintln!("tequila: cannot run '{path}': {e}");
            finish(EXIT_CANNOT_EXECUTE)
        }
    }
}

/// RootsMagic 12's `TFormBorder.Styling` helper dereferences null/low
/// `Self` and scene pointers in this runtime. Patch only the exact known
/// instructions in the mapped image, and only for this app, to route those
/// invalid pointers through its existing false return path.
fn patch_rootsmagic_null_border<H: HostMemory>(image: &mut MappedImage<'_, H>, host: &H) -> bool {
    const RVA: usize = 0x7f8cf0;
    const SIGNATURE: [u8; 23] = [
        0x48, 0x83, 0xec, 0x28, 0x80, 0x79, 0x18, 0x00, 0x74, 0x35, 0x48, 0x8b, 0x41, 0x10, 0x83,
        0xb8, 0x50, 0x01, 0x00, 0x00, 0x00, 0x74, 0x28,
    ];
    const NULL_GUARD: [u8; 5] = [0x48, 0x85, 0xc9, 0x74, 0x36];
    // `bt rax,32; jnc false` fits exactly over the scene-field cmp. BT
    // preserves ZF, so the original JE after it still handles a null field.
    const SCENE_GUARD: [u8; 7] = [0x48, 0x0f, 0xba, 0xe0, 0x20, 0x73, 0x2a];
    if image.size() < RVA + SIGNATURE.len() {
        return false;
    }
    let address = image.base() + RVA;
    let mut actual = [0u8; SIGNATURE.len()];
    if host.read(address, &mut actual).is_err() || actual != SIGNATURE {
        return false;
    }
    let Ok(previous) = image.protect_pages(address, 0x60, Protection::READ_WRITE_EXECUTE) else {
        return false;
    };
    let patched = host.write(address + 4, &NULL_GUARD).is_ok()
        && host.write(address + 14, &SCENE_GUARD).is_ok();
    let _ = image.protect_pages(address, 0x60, previous);
    patched
}

fn rootsmagic_12_path(path: &str) -> bool {
    let path = path.replace('\\', "/").to_ascii_lowercase();
    path.ends_with("/rootsmagic 12/rootsmagic.exe")
}

/// Writes every live surface's last presented frame to `dir` as a binary
/// PPM (`surface_<id>.ppm`), converting BGRA8 to PPM's plain RGB by
/// dropping alpha. Best-effort: a surface with no frame yet, or an I/O
/// failure, is reported on stderr rather than failing the run it is
/// diagnosing.
fn dump_frames(headless: &HeadlessDisplay, dir: &str) {
    if let Err(e) = std::fs::create_dir_all(dir) {
        eprintln!("tequila: cannot create --dump-frame directory '{dir}': {e}");
        return;
    }
    for (id, surface) in headless.surfaces() {
        let Some((width, height, pixels)) = surface.frame else {
            eprintln!("tequila: surface {} has no frame to dump yet", id.0);
            continue;
        };
        let path = Path::new(dir).join(format!("surface_{}.ppm", id.0));
        let result = (|| -> std::io::Result<()> {
            let mut file = std::io::BufWriter::new(std::fs::File::create(&path)?);
            write!(file, "P6\n{width} {height}\n255\n")?;
            for pixel in pixels.chunks_exact(4) {
                file.write_all(&[pixel[2], pixel[1], pixel[0]])?; // BGRA -> RGB
            }
            Ok(())
        })();
        match result {
            Ok(()) => eprintln!("tequila: wrote {}", path.display()),
            Err(e) => eprintln!("tequila: cannot write '{}': {e}", path.display()),
        }
    }
}

fn usage() -> i32 {
    eprintln!(
        "usage: tequila run [--trace] [--trace-file PATH] [--timeout-ms MILLISECONDS] [--drive LETTER=DIR]... [--cwd HOST-DIR] [--env NAME=VALUE]... [--display headless|linux] [--dump-frame DIR] [--click X,Y[,N] | --click-surface ID,X,Y[,N]]... <file.exe> [-- args...]"
    );
    EXIT_USAGE
}
