mod inspect;
mod map;

fn print_usage() {
    eprintln!("usage: tequila inspect <file.exe|file.dll>");
    eprintln!("       tequila map <file.exe|file.dll>");
}

fn main() {
    let mut args = std::env::args().skip(1);
    let code = match (args.next().as_deref(), args.next()) {
        (Some("inspect"), Some(path)) => inspect::run(&path),
        (Some("map"), Some(path)) => map::run(&path),
        _ => {
            print_usage();
            1
        }
    };
    std::process::exit(code);
}
