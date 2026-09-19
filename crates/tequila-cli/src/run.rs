use std::path::Path;

use tequila_fs::Namespace;
use tequila_host_linux::LinuxHost;
use tequila_loader::map_image;
use tequila_observe::FlightRecorder;
use tequila_runtime::{builtin_registry_with, run_image, DirectoryModules};

/// The command could not be started, as opposed to the guest running and
/// exiting non-zero. Follows the shell convention.
const EXIT_NOT_FOUND: i32 = 127;
const EXIT_CANNOT_EXECUTE: i32 = 126;
const EXIT_USAGE: i32 = 2;

struct Options<'a> {
    trace: bool,
    path: &'a str,
    drives: Vec<(char, &'a str)>,
}

/// `--drive C=/some/dir`: which host directory a drive letter is.
fn parse_drive(spec: &str) -> Option<(char, &str)> {
    let (letter, dir) = spec.split_once('=')?;
    let mut chars = letter.chars();
    let (l, rest) = (chars.next()?, chars.next());
    (rest.is_none() && l.is_ascii_alphabetic() && !dir.is_empty()).then_some((l, dir))
}

fn parse_args(args: &[String]) -> Result<Options<'_>, String> {
    let mut trace = false;
    let mut path = None;
    let mut drives = Vec::new();
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--trace" => trace = true,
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
            other if path.is_none() && !other.starts_with("--") => path = Some(other),
            other => return Err(format!("unexpected argument '{other}'")),
        }
    }
    Ok(Options {
        trace,
        path: path.ok_or("no executable given")?,
        drives,
    })
}

/// Runs `tequila run [--trace] [--drive X=DIR]... <path>`: maps the PE32+
/// executable and the application DLLs beside it, runs it, and exits with
/// the process's exit code (Linux keeps only the low 8 bits of an exit
/// status).
///
/// `--drive` says which host directory a drive letter is; only mapped
/// drives exist. With none given, `C:` is the executable's own directory,
/// as an installed application would see it. With `--trace` the flight
/// recorder is written to stderr as newline-delimited JSON afterwards.
/// Exits the process itself with the guest's exit code, or a code of its
/// own when the guest could not be run.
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
        namespace.map_drive('C', dir);
    }
    for (letter, host_dir) in &options.drives {
        namespace.map_drive(*letter, host_dir);
    }

    let host = LinuxHost::new();
    let recorder = FlightRecorder::new(1024);
    execute(
        path,
        &data,
        &host,
        &DirectoryModules::new(dir),
        namespace,
        &recorder,
        options.trace,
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
    namespace: Namespace,
    recorder: &FlightRecorder,
    trace: bool,
) -> ! {
    let finish = |code: i32| -> ! {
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
    let registry = builtin_registry_with(host, namespace);
    match run_image(&image, host, modules, &registry, Some(recorder)) {
        Ok(outcome) => finish((outcome.exit_code & 0xff) as i32),
        Err(e) => {
            eprintln!("tequila: cannot run '{path}': {e}");
            finish(EXIT_CANNOT_EXECUTE)
        }
    }
}

fn usage() -> i32 {
    eprintln!("usage: tequila run [--trace] [--drive LETTER=DIR]... <file.exe>");
    EXIT_USAGE
}
