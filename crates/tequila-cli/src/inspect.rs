use tequila_pe::{Machine, PeImage, ResourceDirectory, ResourceId, ResourceNode};

fn subsystem_name(subsystem: u16) -> &'static str {
    match subsystem {
        1 => "NATIVE",
        2 => "WINDOWS_GUI",
        3 => "WINDOWS_CUI",
        7 => "POSIX_CUI",
        9 => "WINDOWS_CE_GUI",
        10 => "EFI_APPLICATION",
        14 => "XBOX",
        _ => "UNKNOWN",
    }
}

fn machine_name(machine: Machine) -> String {
    match machine {
        Machine::Amd64 => "AMD64".to_string(),
        Machine::I386 => "I386".to_string(),
        Machine::Arm64 => "ARM64".to_string(),
        Machine::Unknown(value) => format!("UNKNOWN({value:#06x})"),
    }
}

fn print_resource_tree(dir: &ResourceDirectory, depth: usize) {
    let indent = "  ".repeat(depth);
    for entry in &dir.entries {
        let id = match &entry.id {
            ResourceId::Name(name) => format!("\"{name}\""),
            ResourceId::Id(id) => id.to_string(),
        };
        match &entry.node {
            ResourceNode::Directory(sub) => {
                println!("{indent}- {id}/");
                print_resource_tree(sub, depth + 1);
            }
            ResourceNode::Data(data) => {
                println!(
                    "{indent}- {id}: rva={:#x} size={}",
                    data.data_rva, data.size
                );
            }
        }
    }
}

/// Runs `tequila inspect <path>`, printing a human-readable summary of the
/// PE32+ image's headers and data directories. Returns a process exit code.
pub fn run(path: &str) -> i32 {
    let data = match std::fs::read(path) {
        Ok(data) => data,
        Err(e) => {
            eprintln!("tequila: cannot read '{path}': {e}");
            return 1;
        }
    };

    let image = match PeImage::parse(&data) {
        Ok(image) => image,
        Err(e) => {
            eprintln!("tequila: '{path}' failed to parse: {e}");
            return 1;
        }
    };

    println!("{path}");
    println!(
        "  machine:            {}",
        machine_name(image.coff_header.machine)
    );
    println!(
        "  sections:           {}",
        image.coff_header.number_of_sections
    );
    println!("  is DLL:             {}", image.coff_header.is_dll());
    println!(
        "  subsystem:          {}",
        subsystem_name(image.optional_header.subsystem)
    );
    println!(
        "  image base:         {:#x}",
        image.optional_header.image_base
    );
    println!(
        "  entry point RVA:    {:#x}",
        image.optional_header.address_of_entry_point
    );
    println!(
        "  size of image:      {:#x}",
        image.optional_header.size_of_image
    );

    println!("  sections:");
    for section in &image.sections.0 {
        println!(
            "    {:<10} rva={:#010x} vsize={:#x} raw_off={:#x} raw_size={:#x}",
            section.name(),
            section.virtual_address,
            section.virtual_size,
            section.pointer_to_raw_data,
            section.size_of_raw_data,
        );
    }

    match image.imports() {
        Ok(modules) => {
            println!("  imports: {} module(s)", modules.len());
            for module in &modules {
                println!(
                    "    {} ({} function(s), IAT at rva {:#x})",
                    module.name,
                    module.functions.len(),
                    module.iat_rva
                );
            }
        }
        Err(e) => println!("  imports: PARSE ERROR: {e}"),
    }

    match image.exports() {
        Ok(exports) => println!("  exports: {} entry(ies)", exports.len()),
        Err(e) => println!("  exports: PARSE ERROR: {e}"),
    }

    match image.base_relocations() {
        Ok(relocs) => println!("  base relocations: {}", relocs.len()),
        Err(e) => println!("  base relocations: PARSE ERROR: {e}"),
    }

    match image.tls_directory() {
        Ok(Some(_)) => println!("  TLS directory: present"),
        Ok(None) => println!("  TLS directory: absent"),
        Err(e) => println!("  TLS directory: PARSE ERROR: {e}"),
    }

    match image.exception_table() {
        Ok(entries) => println!("  exception table: {} function(s)", entries.len()),
        Err(e) => println!("  exception table: PARSE ERROR: {e}"),
    }

    match image.resources() {
        Ok(Some(root)) => {
            println!("  resources:");
            print_resource_tree(&root, 2);
        }
        Ok(None) => println!("  resources: absent"),
        Err(e) => println!("  resources: PARSE ERROR: {e}"),
    }

    0
}
