use tequila_host_linux::LinuxHostMemory;
use tequila_loader::map_image;
use tequila_observe::FlightRecorder;

/// Runs `tequila map <path>`, mapping the PE32+ image into this process's
/// address space and printing where everything landed. Returns a process
/// exit code.
pub fn run(path: &str) -> i32 {
    let data = match std::fs::read(path) {
        Ok(data) => data,
        Err(e) => {
            eprintln!("tequila: cannot read '{path}': {e}");
            return 1;
        }
    };

    let host = LinuxHostMemory::new();
    let recorder = FlightRecorder::new(1024);
    let image = match map_image(&data, &host, Some(&recorder)) {
        Ok(image) => image,
        Err(e) => {
            eprintln!("tequila: '{path}' failed to map: {e}");
            return 1;
        }
    };

    println!("{path}");
    println!("  preferred base:     {:#x}", image.preferred_base());
    println!("  actual base:        {:#x}", image.base());
    println!("  size:               {:#x}", image.size());
    println!("  needs rebase:       {}", image.needs_rebase());
    println!("  relocations applied: {}", image.relocations_applied());
    println!("  entry point:        {:#x}", image.entry_point());
    println!("  sections:");
    for section in image.sections() {
        println!(
            "    {:<10} rva={:#010x} size={:#x} protection={}",
            section.name, section.rva, section.size, section.protection,
        );
    }
    println!(
        "  flight recorder:    {} event(s)",
        recorder.snapshot().len()
    );

    0
}
