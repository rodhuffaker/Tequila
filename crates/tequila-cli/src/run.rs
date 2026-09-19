use tequila_host_linux::LinuxHostMemory;
use tequila_loader::map_image;
use tequila_observe::FlightRecorder;
use tequila_runtime::{builtin_registry, run_image, DirectoryModules};

/// The command could not be started, as opposed to the guest running and
/// exiting non-zero. Follows the shell convention.
const EXIT_NOT_FOUND: i32 = 127;
const EXIT_CANNOT_EXECUTE: i32 = 126;

/// Runs `tequila run [--trace] <path>`: maps the PE32+ executable and the
/// application DLLs beside it, runs it, and exits with the process's exit code (Linux keeps
/// only the low 8 bits of an exit status). With `--trace` the flight
/// recorder is written to stderr as newline-delimited JSON afterwards.
/// Returns a process exit code.
pub fn run(args: &[String]) -> i32 {
    let mut trace = false;
    let mut path = None;
    for arg in args {
        match arg.as_str() {
            "--trace" => trace = true,
            other if path.is_none() && !other.starts_with("--") => path = Some(other),
            _ => return usage(),
        }
    }
    let Some(path) = path else { return usage() };

    let data = match std::fs::read(path) {
        Ok(data) => data,
        Err(e) => {
            eprintln!("tequila: cannot read '{path}': {e}");
            return EXIT_NOT_FOUND;
        }
    };

    let host = LinuxHostMemory::new();
    let recorder = FlightRecorder::new(1024);
    // Application DLLs are found next to the executable, as an installed
    // application would have them.
    let dir = std::path::Path::new(path)
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(std::path::Path::new("."));
    let code = execute(path, &data, &host, &DirectoryModules::new(dir), &recorder);

    if trace {
        if let Err(e) = recorder.freeze_to_writer(&mut std::io::stderr().lock()) {
            eprintln!("tequila: cannot write trace: {e}");
        }
    }
    code
}

fn execute(
    path: &str,
    data: &[u8],
    host: &LinuxHostMemory,
    modules: &DirectoryModules,
    recorder: &FlightRecorder,
) -> i32 {
    let image = match map_image(data, host, Some(recorder)) {
        Ok(image) => image,
        Err(e) => {
            eprintln!("tequila: '{path}' failed to map: {e}");
            return EXIT_CANNOT_EXECUTE;
        }
    };
    // An image runs until it calls an import Tequila does not implement.
    let registry = builtin_registry(host);
    match run_image(&image, host, modules, &registry, Some(recorder)) {
        Ok(outcome) => (outcome.exit_code & 0xff) as i32,
        Err(e) => {
            eprintln!("tequila: cannot run '{path}': {e}");
            EXIT_CANNOT_EXECUTE
        }
    }
}

fn usage() -> i32 {
    eprintln!("usage: tequila run [--trace] <file.exe>");
    2
}
