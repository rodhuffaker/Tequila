mod inspect;
mod install;
mod map;
mod run;

fn print_usage() {
    eprintln!("usage: tequila inspect <file.exe|file.dll>");
    eprintln!("       tequila map <file.exe|file.dll>");
    eprintln!("       tequila run [--trace] [--timeout-ms MILLISECONDS] [--drive LETTER=DIR]... [--app NAME] <file.exe>");
    eprintln!("       tequila install <Setup.exe> [--name NAME] [--display headless|linux]");
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match args.split_first() {
        Some((cmd, [path])) if cmd == "inspect" => inspect::run(path),
        Some((cmd, [path])) if cmd == "map" => map::run(path),
        Some((cmd, rest)) if cmd == "run" => match install::expand_app_flag(rest) {
            Ok(expanded) => run::run(&expanded),
            Err(message) => {
                eprintln!("tequila: {message}");
                2
            }
        },
        Some((cmd, rest)) if cmd == "install" => install::run(rest),
        _ => {
            print_usage();
            1
        }
    };
    std::process::exit(code);
}
