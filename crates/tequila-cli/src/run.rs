use tequila_host_linux::LinuxHostMemory;
use tequila_loader::map_image;
use tequila_observe::FlightRecorder;
use tequila_runtime::{run_entry_point, Registry};

/// The command could not be started, as opposed to the guest running and
/// exiting non-zero. Follows the shell convention.
const EXIT_NOT_FOUND: i32 = 127;
const EXIT_CANNOT_EXECUTE: i32 = 126;

/// Runs `tequila run [--trace] <path>`: maps the PE32+ executable, runs its
/// entry point, and exits with the entry point's return value (Linux keeps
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
    let code = execute(path, &data, &host, &recorder);

    if trace {
        if let Err(e) = recorder.freeze_to_writer(&mut std::io::stderr().lock()) {
            eprintln!("tequila: cannot write trace: {e}");
        }
    }
    code
}

fn execute(path: &str, data: &[u8], host: &LinuxHostMemory, recorder: &FlightRecorder) -> i32 {
    let image = match map_image(data, host, Some(recorder)) {
        Ok(image) => image,
        Err(e) => {
            eprintln!("tequila: '{path}' failed to map: {e}");
            return EXIT_CANNOT_EXECUTE;
        }
    };
    // No behaviors are implemented yet, so an image runs until it first
    // calls an import.
    let registry = Registry::new();
    match run_entry_point(&image, host, &registry, Some(recorder)) {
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
